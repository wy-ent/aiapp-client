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
    host: '127.0.0.1',
    port: 5273,
    strictPort: true,
    // 开发时把接口请求转给本地后端（端口由 dev.sh 决定，默认 8081）。
    proxy: {
      '/api': {
        target: process.env.AIAPP_BACKEND_URL || 'http://127.0.0.1:8081',
        changeOrigin: true,
      },
    },
  },
});
