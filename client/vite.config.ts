import { defineConfig } from 'vite';
import solidPlugin from 'vite-plugin-solid';
import tailwindcss from '@tailwindcss/vite';
import { VitePWA } from 'vite-plugin-pwa';
import path from 'node:path';

export default defineConfig({
  plugins: [
    tailwindcss(),
    solidPlugin(),
    VitePWA({
      registerType: 'autoUpdate',
      // Inline workbox config — generates sw.js at build time
      workbox: {
        globPatterns: ['**/*.{js,css,html,ico,png,svg,wasm,woff2}'],
        // onnxruntime-web's wasm is 25 MB and is fetched lazily (parakeet.js
        // points ORT at its CDN by default); precaching it would blow the
        // service-worker budget and download it for users who never use STT.
        globIgnores: ['**/ort-wasm-*.wasm'],
        navigateFallbackDenylist: [/^\/api/, /^\/ws/],
        disableDevLogs: true,
        // Take over immediately on update — don't wait for all tabs to close.
        // Combined with the _headers no-cache rules for index.html/sw.js this
        // ensures users see the new version on next hard-refresh or tab open.
        skipWaiting: true,
        clientsClaim: true,
      },
      // Web app manifest
      manifest: {
        name: 'NO-SDR',
        short_name: 'NO-SDR',
        description: 'Multi-user WebSDR with live spectrum and waterfall, analog and digital demodulation, and deep signal analysis.',
        start_url: '/',
        display: 'standalone',
        display_override: ['standalone', 'minimal-ui'],
        orientation: 'any',
        background_color: '#07090e',
        theme_color: '#07090e',
        categories: ['utilities', 'productivity'],
        icons: [
          {
            src: '/icons/icon-192.png',
            sizes: '192x192',
            type: 'image/png',
            purpose: 'any',
          },
          {
            src: '/icons/icon-512.png',
            sizes: '512x512',
            type: 'image/png',
            purpose: 'any',
          },
          {
            src: '/icons/icon-192-maskable.png',
            sizes: '192x192',
            type: 'image/png',
            purpose: 'maskable',
          },
          {
            src: '/icons/icon-512-maskable.png',
            sizes: '512x512',
            type: 'image/png',
            purpose: 'maskable',
          },
        ],
      },
      // Dev mode: show SW in development too so install prompt works during dev
      devOptions: {
        enabled: true,
        type: 'module',
      },
    }),
  ],
  resolve: {
    alias: {
      '~': path.resolve(__dirname, 'src'),
    },
  },
  // Speech-to-Text's Parakeet worker dynamically imports onnxruntime-web, which
  // needs ES output; the worker is created with { type: 'module' }.
  worker: {
    format: 'es',
  },
  server: {
    port: 3001,
    proxy: {
      '/ws': {
        target: 'ws://localhost:3000',
        ws: true,
      },
      '/api': {
        target: 'http://localhost:3000',
      },
    },
  },
  build: {
    target: 'esnext',
    outDir: 'dist',
    sourcemap: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes('node_modules')) {
            // Parakeet's ORT runtime is only fetched when that model is picked;
            // keeping it out of the eager vendor chunk avoids shipping ~20 MB
            // of ONNX Runtime to users who never open Speech to Text.
            if (id.includes('onnxruntime') || id.includes('parakeet.js')) return undefined;
            if (id.includes('solid-js') || id.includes('@solidjs')) return 'solid';
            if (id.includes('opus-decoder') || id.includes('fflate')) return 'codecs';
            return 'vendor';
          }
          if (id.includes('/src/engine/')) return 'engine';
          if (id.includes('/src/components/')) return 'components';
          return undefined;
        },
      },
    },
  },
});
