<script setup>
// File badge: folder glyph or a page with a colored extension label.
import { computed } from 'vue'
const props = defineProps({ type: { type: Object, required: true }, size: { type: Number, default: 28 } })
const label = computed(() => (props.type.ext || '').slice(0, 4).toUpperCase())
</script>

<template>
  <svg v-if="type.key === 'dir'" :width="size" :height="size" viewBox="0 0 32 32" class="fi" aria-hidden="true">
    <path d="M3 8.5A2.5 2.5 0 0 1 5.5 6h6.4l2.6 2.6h12A2.5 2.5 0 0 1 29 11.1v13.4a2.5 2.5 0 0 1-2.5 2.5h-21A2.5 2.5 0 0 1 3 24.5z" fill="#d9a63a" />
    <path d="M3 12.5A2.5 2.5 0 0 1 5.5 10h21a2.5 2.5 0 0 1 2.5 2.5v12a2.5 2.5 0 0 1-2.5 2.5h-21A2.5 2.5 0 0 1 3 24.5z" :fill="type.color" />
    <path d="M3 13h26" stroke="rgba(255,255,255,.35)" stroke-width="1" />
  </svg>
  <svg v-else :width="size" :height="size" viewBox="0 0 32 32" class="fi" aria-hidden="true">
    <path d="M8 3h11l7 7v17a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z" fill="var(--surface-3)" stroke="var(--border-strong)" />
    <path d="M19 3v5a2 2 0 0 0 2 2h5" fill="none" stroke="var(--border-strong)" />
    <rect v-if="label" x="3" y="16" :width="Math.max(14, label.length * 5.2 + 6)" height="9" rx="2" :fill="type.color" />
    <text
      v-if="label"
      x="6"
      y="22.8"
      font-size="6.4"
      font-weight="700"
      font-family="Segoe UI, sans-serif"
      fill="#fff"
      letter-spacing=".3"
    >{{ label }}</text>
    <rect v-else x="10" y="15" width="12" height="2" rx="1" :fill="type.color" />
  </svg>
</template>

<style scoped>
.fi {
  flex: none;
  display: block;
}
</style>
