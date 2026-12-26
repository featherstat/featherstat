import { defineConfig, loadEnv } from 'vite';
import react from '@vitejs/plugin-react';

export default defineConfig(({ mode }) => {
  // The Featherstat server the dev proxy talks to. FEATHERSTAT_SERVER (environment or .env) points it at another one.
  const SERVER = loadEnv(mode, '.', 'FEATHERSTAT_').FEATHERSTAT_SERVER || 'http://localhost:7700';
  return {
    plugins: [react()],
    base: '/',
    server: {
      port: 5180,
      strictPort: true,
      proxy: {
        '/api': { target: SERVER, changeOrigin: true, ws: true },
        // Exact match only: a plain '/e' prefix would also swallow the /explore and /events pages.
        '^/e(\\?.*)?$': { target: SERVER, changeOrigin: true },
        '/t.js': { target: SERVER, changeOrigin: true },
      },
    },
    build: {
      outDir: 'dist',
      assetsDir: 'assets',
      sourcemap: false,
      target: 'es2022',
    },
  };
});
