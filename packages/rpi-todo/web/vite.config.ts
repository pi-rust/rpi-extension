import { defineConfig } from "vite";

export default defineConfig({
  base: "/extensions/rpi-todo/",
  build: {
    outDir: "../web-assets/rpi_todo/ui",
    emptyOutDir: false,
    lib: {
      entry: "src/main.ts",
      formats: ["es"],
      fileName: () => "status.js",
    },
    minify: "esbuild",
    target: "es2020",
  },
});
