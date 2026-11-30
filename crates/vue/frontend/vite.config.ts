import { defineConfig } from 'vite';
import vue from '@vitejs/plugin-vue';

// Relative base so the same build works inside the Tauri WebView, from a static host
// and from the backend origin.
export default defineConfig({
  plugins: [vue()],
  base: './',
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    rollupOptions: {
      input: {
        main: 'index.html',
        admin: 'admin.html',
      },
    },
  },
  server: {
    // Not 5173: the Trae extension host holds it on this machine, and Tauri devUrl must match.
    port: 5273,
    strictPort: true,
  },
});
