import { useEffect, useMemo, useRef } from 'react'
import { sanitizeHtml } from '@/lib/markdown'

interface EpubSandboxProps {
  title: string
  chapterHtml: string
  onSelectText?: (text: string) => void
}

/**
 * Isolated EPUB renderer (plan §2#10).
 * Uses `sandbox="allow-scripts"` WITHOUT `allow-same-origin` so embedded XHTML/JS
 * cannot access Tauri IPC, cookies, localStorage, or parent DOM.
 * Communication happens strictly via structured `postMessage`.
 */
export function EpubSandbox({ title, chapterHtml, onSelectText }: EpubSandboxProps) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null)

  const srcDoc = useMemo(() => {
    const safeBody = sanitizeHtml(chapterHtml)
    return `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data: blob:; style-src 'unsafe-inline'; script-src 'unsafe-inline';" />
<title>${title.replace(/[<>&"]/g, '')}</title>
<style>
  body {
    margin: 0;
    padding: 28px 32px;
    font-family: "SF Pro Text", "PingFang SC", -apple-system, sans-serif;
    font-size: 16px;
    line-height: 1.75;
    color: #e8e6e0;
    background: #141518;
    max-width: 68ch;
  }
  img { max-width: 100%; height: auto; }
</style>
</head>
<body>
${safeBody}
<script>
  document.addEventListener('mouseup', () => {
    const sel = String(window.getSelection() || '').trim();
    if (sel.length > 0 && window.parent) {
      window.parent.postMessage({ source: 'folio-epub-sandbox', type: 'selection', text: sel.slice(0, 2000) }, '*');
    }
  });
</script>
</body>
</html>`
  }, [title, chapterHtml])

  useEffect(() => {
    function handleMessage(evt: MessageEvent) {
      if (evt.source !== iframeRef.current?.contentWindow || evt.origin !== 'null') return
      const data = evt.data as { source?: string; type?: string; text?: string } | null
      if (data?.source === 'folio-epub-sandbox' && data.type === 'selection' && typeof data.text === 'string') {
        onSelectText?.(data.text)
      }
    }
    window.addEventListener('message', handleMessage)
    return () => window.removeEventListener('message', handleMessage)
  }, [onSelectText])

  return (
    <iframe
      ref={iframeRef}
      title={`EPUB 沙箱预览：${title}`}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      srcDoc={srcDoc}
      data-testid="epub-sandbox-iframe"
      className="h-full w-full border-0 bg-canvas"
    />
  )
}
