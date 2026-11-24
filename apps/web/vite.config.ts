import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// 개발 시: UI는 Vite(5173), API는 엔진(기본 25580, `DSE_ENGINE`으로 바꿈)으로 프록시.
// 배포 시: 빌드 결과(dist)를 엔진(dse-api)이 바이너리에 내장해 서빙한다.
const ENGINE = process.env.DSE_ENGINE ?? 'http://127.0.0.1:25580';

export default defineConfig({
  plugins: [svelte()],
  server: {
    host: '127.0.0.1',
    port: 5173,
    strictPort: true,
    proxy: {
      '/api': { target: ENGINE, ws: true },
    },
  },
  build: {
    target: 'es2022',
    outDir: 'dist',
    emptyOutDir: true,
  },
});
