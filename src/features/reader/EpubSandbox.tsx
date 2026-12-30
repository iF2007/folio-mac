import { useEffect, useMemo, useRef } from 'react'
import { useI18n } from '@/lib/i18n'
import { sanitizeHtml } from '@/lib/markdown'
import type { SelectionAnchor } from './ReflowPane'

interface EpubSandboxProps {
  title: string
  chapterHtml: string
  theme?: 'dark' | 'light'
  fontFamily?: 'sans' | 'serif'
  fontSizePx?: number
  lineHeight?: number
  measureCh?: number
  onSelectText?: (text: string, anchor?: SelectionAnchor) => void
}

/**
 * Isolated EPUB chapter preview.
 * Uses `sandbox="allow-scripts"` WITHOUT `allow-same-origin` so embedded XHTML/JS
 * cannot access Tauri IPC, cookies, localStorage, or parent DOM.
 * Communication happens strictly via structured `postMessage`.
 */
export function EpubSandbox({
  title,
  chapterHtml,
  theme = 'dark',
  fontFamily = 'sans',
  fontSizePx = 16,
  lineHeight = 1.75,
  measureCh = 68,
  onSelectText,
}: EpubSandboxProps) {
  const { locale, t } = useI18n()
  const iframeRef = useRef<HTMLIFrameElement | null>(null)

  const srcDoc = useMemo(() => {
    const safeBody = sanitizeHtml(chapterHtml)
    const palette =
      theme === 'light'
        ? { bg: '#ffffff', fg: '#0f172a', muted: '#64748b', border: '#e2e8f0', link: '#2563eb' }
        : { bg: '#0f1012', fg: '#f0efe9', muted: '#8e939e', border: '#292c33', link: '#4f8ef7' }
    const fontCss =
      fontFamily === 'serif'
        ? '"New York", "Songti SC", "STSong", Georgia, serif'
        : '"SF Pro Text", "PingFang SC", -apple-system, sans-serif'

    return `<!doctype html>
<html lang="${locale}">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline';" />
<title>${title.replace(/[<>&"]/g, '')}</title>
<style>
  :root { color-scheme: ${theme}; }
  body {
    margin: 0 auto;
    padding: 28px 32px;
    font-family: ${fontCss};
    font-size: ${fontSizePx}px;
    line-height: ${lineHeight};
    color: ${palette.fg};
    background: ${palette.bg};
    max-width: ${measureCh}ch;
  }
  a { color: ${palette.link}; }
  blockquote { border-left: 2px solid ${palette.border}; margin-left: 0; padding-left: 14px; color: ${palette.muted}; }
  img { max-width: 100%; height: auto; }
</style>
</head>
<body>
${safeBody}
<script>
  document.addEventListener('mouseup', (e) => {
    const s = window.getSelection();
    const sel = String(s || '').trim();
    if (sel.length > 0 && window.parent) {
      let rect = null;
      try {
        if (s && s.rangeCount > 0) {
          const r = s.getRangeAt(0).getBoundingClientRect();
          if (r.width > 0 || r.height > 0) rect = { top: r.top, bottom: r.bottom, left: r.left, right: r.right };
        }
      } catch (_) {}
      window.parent.postMessage({ source: 'folio-epub-sandbox', type: 'selection', text: sel.slice(0, 2000), clientX: e.clientX, clientY: e.clientY, rect }, '*');
    }
  });
</script>
</body>
</html>`
  }, [title, chapterHtml, theme, fontFamily, fontSizePx, lineHeight, measureCh, locale])

  useEffect(() => {
    function handleMessage(evt: MessageEvent) {
      if (evt.source !== iframeRef.current?.contentWindow || evt.origin !== 'null') return
      const data = evt.data as {
        source?: string; type?: string; text?: string
        clientX?: number; clientY?: number
        rect?: { top: number; bottom: number; left: number; right: number } | null
      } | null
      if (
        data?.source === 'folio-epub-sandbox' &&
        data.type === 'selection' &&
        typeof data.text === 'string'
      ) {
        const frame = iframeRef.current?.getBoundingClientRect()
        let anchor: SelectionAnchor | undefined
        if (frame && (data.rect || typeof data.clientX === 'number')) {
          const r = data.rect
          const cx = frame.left + (typeof data.clientX === 'number' ? data.clientX : r ? (r.left + r.right) / 2 : 0)
          const cy = frame.top + (typeof data.clientY === 'number' ? data.clientY : r ? r.top : 0)
          anchor = {
            clientX: cx, clientY: cy,
            top: frame.top + (r ? r.top : data.clientY ?? 0),
            bottom: frame.top + (r ? r.bottom : data.clientY ?? 0),
            left: frame.left + (r ? r.left : data.clientX ?? 0),
            right: frame.left + (r ? r.right : data.clientX ?? 0),
          }
        }
        onSelectText?.(data.text, anchor)
      }
    }
    window.addEventListener('message', handleMessage)
    return () => window.removeEventListener('message', handleMessage)
  }, [onSelectText])

  return (
    <iframe
      ref={iframeRef}
      title={t.reader.epubIframeTitle(title)}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      srcDoc={srcDoc}
      data-testid="epub-sandbox-iframe"
      className="h-full w-full border-0 bg-canvas"
    />
  )
}
