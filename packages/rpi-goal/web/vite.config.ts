import { defineConfig } from "vite";

export default defineConfig({
  base: "/extensions/rpi-goal/",
  build: {
    outDir: "../web-assets/rpi_goal/ui",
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
