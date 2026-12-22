import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';

export default defineConfig({
  plugins: [react(), tailwindcss()],
  define: {
    'process.env': {},
  },
  server: {
    // Loopback-only by default. Opt into LAN dev explicitly with
    // SILICA_VITE_HOST=0.0.0.0 (do not re-enable allowedHosts: true; it
    // disables Vite's DNS-rebinding protection).
    host: process.env.SILICA_VITE_HOST || '127.0.0.1',
    port: 3000,
    strictPort: true,
    proxy: {
      '/health': 'http://127.0.0.1:3000',
    },
  },
  preview: {
    host: '127.0.0.1',
    port: 3000,
  },
  build: {
    chunkSizeWarningLimit: 600,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes('node_modules')) {
            if (id.includes('lucide-react')) return 'vendor-icons';
            if (/[\\/](react|react-dom|scheduler)[\\/]/.test(id)) return 'vendor-react';
          }
          return undefined;
        },
      },
    },
  },
});
