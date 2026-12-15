import { defineVitestConfig } from '@nuxt/test-utils/config'

export default defineVitestConfig({
  test: {
    environment: 'nuxt',
    include: ['test/**/*.test.ts'],
    coverage: {
      provider: 'v8',
      reporter: ['text-summary', 'lcov'],
      // Every app file counts, tested or not, so the number cannot be raised by leaving files out.
      include: ['app/**/*.{ts,vue}'],
      exclude: ['app/locales/**', 'app/utils/types.ts'],
    },
  },
})
