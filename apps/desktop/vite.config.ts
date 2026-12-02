import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const intelligenceEnabled = (process.env.SEEVON_EDITION ?? "beta").toLowerCase() !== "stable";

export default defineConfig({
  plugins: [react()],
  define: {
    __SEEVON_INTELLIGENCE__: JSON.stringify(intelligenceEnabled),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
});
