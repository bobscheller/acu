import { resolve } from "node:path";
import { defineConfig } from "vite";
import { viteSingleFile } from "vite-plugin-singlefile";

export default defineConfig({
  plugins: [viteSingleFile()],
  build: {
    outDir: resolve(__dirname, "../plugin/static"),
    emptyOutDir: true,
    rollupOptions: {
      input: resolve(__dirname, "control-center.html"),
    },
  },
});
