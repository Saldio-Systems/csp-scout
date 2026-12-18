export default defineNuxtConfig({
  compatibilityDate: '2026-12-01',
  ssr: false,
  modules: ['@nuxt/ui'],
  css: ['~/assets/css/main.css'],
  devtools: { enabled: false },
  typescript: { strict: true },
  app: {
    head: {
      title: 'CSPScout',
      htmlAttrs: { lang: 'en' },
      meta: [{ name: 'referrer', content: 'no-referrer' }],
      link: [
        { rel: 'icon', href: '/favicon.ico', sizes: '32x32' },
        { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' },
        { rel: 'apple-touch-icon', href: '/apple-touch-icon.png' },
        { rel: 'manifest', href: '/site.webmanifest' },
      ],
    },
  },
  colorMode: { preference: 'dark', fallback: 'dark' },
  // Icons ship inside the bundle: no Iconify API calls, so the UI's CSP stays 'self'.
  icon: {
    provider: 'none',
    clientBundle: { scan: true, sizeLimitKb: 512 },
  },
  // Inter and JetBrains Mono are downloaded at build time and served from /_fonts.
  fonts: {
    families: [
      { name: 'Inter', provider: 'google', weights: [400, 500, 600, 700] },
      { name: 'JetBrains Mono', provider: 'google', weights: [400, 500] },
    ],
  },
  nitro: {
    // Dev only (containers: Envoy). Host stays as the browser sent it, or the CSRF origin check fails.
    devProxy: {
      '/api': { target: 'http://127.0.0.1:8080/api', changeOrigin: false },
      '/r': { target: 'http://127.0.0.1:8080/r', changeOrigin: false },
    },
  },
})
