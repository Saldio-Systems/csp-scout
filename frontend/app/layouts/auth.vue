<template>
  <main class="flex min-h-dvh items-center justify-center bg-[radial-gradient(ellipse_at_top,var(--ui-bg-elevated),var(--ui-bg))] p-4">
    <div class="w-full max-w-sm">
      <div class="mb-8 flex flex-col items-center gap-3 text-center">
        <img src="/favicon.svg" alt="" class="size-11">
        <div>
          <h1 class="text-xl font-semibold text-highlighted">CSPScout</h1>
          <p class="text-sm text-muted">{{ t('auth.tagline') }}</p>
        </div>
      </div>
      <slot />
      <MadeBy placement="login" class="mt-8 block text-center" />
    </div>
  </main>
</template>
