import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// The build is embedded in the binary (build.rs), so it stays one folder of plain files.
export default defineConfig({
  plugins: [react()],
  build: { outDir: "dist", emptyOutDir: true },
});
