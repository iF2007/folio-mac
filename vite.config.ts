import babel from '@rolldown/plugin-babel'
import tailwindcss from '@tailwindcss/vite'
import react, { reactCompilerPreset } from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  plugins: [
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
              name: 'pdfjs-vendor',
              test: /[\\/]node_modules[\\/]pdfjs-dist[\\/]/,
              priority: 35,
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
