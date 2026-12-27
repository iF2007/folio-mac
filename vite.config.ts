import babel from '@rolldown/plugin-babel'
import tailwindcss from '@tailwindcss/vite'
import react, { reactCompilerPreset } from '@vitejs/plugin-react'
import { defineConfig, type Plugin } from 'vite'

/**
 * Strip legacy `.woff` and `.ttf` fallbacks from KaTeX CSS on macOS WKWebView (Safari 17+),
 * keeping only `.woff2` fonts (~800 KiB and 40 asset files saved).
 */
function stripLegacyKatexFonts(): Plugin {
  const LEGACY_FONT_SRC_RE =
    /,\s*url\([^)]+\.(?:woff|ttf)(?:\?[^)]*)?\)\s*format\(["'](?:woff|truetype)["']\)/g
  return {
    name: 'folio-strip-legacy-katex-fonts',
    enforce: 'pre',
    transform(code, id) {
      if (!/[\\/]katex[\\/]dist[\\/]katex(?:\.min)?\.css(?:$|\?)/.test(id)) return null
      return {
        code: code.replace(LEGACY_FONT_SRC_RE, ''),
        map: null,
      }
    },
  }
}

export default defineConfig({
  plugins: [
    stripLegacyKatexFonts(),
    tailwindcss(),
    react(),
    babel({ presets: [reactCompilerPreset()] }),
  ],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  resolve: {
    alias: {
      '@': '/src',
    },
  },
  build: {
    target: 'safari17',
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            {
              name: 'react-vendor',
              test: /[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/,
              priority: 40,
            },
            {
              name: 'katex-vendor',
              test: /[\\/]node_modules[\\/]katex[\\/]/,
              priority: 30,
            },
            {
              name: 'markdown-vendor',
              test: /[\\/]node_modules[\\/](react-markdown|remark-|rehype-|unified|mdast-|hast-|micromark|unist-|vfile|dompurify|property-information|character-entities|decode-named-character-reference|ccount|comma-separated-tokens|space-separated-tokens|html-url-attributes|devlop|bail|is-plain-obj|trough|zwitch|longest-streak|markdown-table|estree-|parse-entities|stringify-entities|trim-lines|web-namespaces)/,
              priority: 25,
            },
          ],
        },
      },
    },
  },
})
