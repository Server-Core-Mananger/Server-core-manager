import { defineConfig } from 'vite';

// 构建产物由 Pode 以 /ui/ 静态路由提供；所有资源都用相对该前缀的绝对路径。
export default defineConfig({
  base: '/ui/',
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: 'es2020',
  },
});
