import { defineConfig } from 'vite'

// Source maps for the upload; sentry-cli adds the debug IDs after the build. The SDK goes
// into its own chunk, so the app's stack frames come from a small bundle of their own.
export default defineConfig({
  build: {
    sourcemap: true,
    rollupOptions: {
      output: { manualChunks: (id) => (id.includes('node_modules') ? 'vendor' : undefined) },
    },
  },
})
