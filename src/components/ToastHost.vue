<script setup>
import Icon from './Icon.vue'
import { state, dismissToast } from '../lib/store'
const ICON = { ok: 'check', error: 'alert', warn: 'alert', info: 'info' }
</script>

<template>
  <transition-group tag="div" name="toast" class="toasts">
    <div v-for="t in state.toasts" :key="t.id" class="toast" :class="t.kind" @click="dismissToast(t.id)">
      <span class="ic"><Icon :name="ICON[t.kind] || 'info'" :size="14" /></span>
      <span class="msg">{{ t.message }}</span>
    </div>
  </transition-group>
</template>

<style scoped>
.toasts {
  position: fixed;
  right: 18px;
  bottom: 18px;
  z-index: 70;
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  gap: 8px;
  pointer-events: none;
}
.toast {
  pointer-events: auto;
  display: flex;
  align-items: flex-start;
  gap: 10px;
  max-width: 420px;
  padding: 10px 14px 10px 10px;
  border-radius: var(--radius);
  background: color-mix(in srgb, var(--surface-2) 94%, transparent);
  backdrop-filter: blur(16px);
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  cursor: pointer;
  --c: var(--info);
}
.toast.ok {
  --c: var(--ok);
}
.toast.error {
  --c: var(--danger);
}
.toast.warn {
  --c: var(--warn);
}
.ic {
  width: 22px;
  height: 22px;
  flex: none;
  display: grid;
  place-items: center;
  border-radius: 50%;
  color: var(--c);
  background: color-mix(in srgb, var(--c) 16%, transparent);
}
.msg {
  padding-top: 2px;
  line-height: 1.4;
  word-break: break-word;
}
.toast-enter-active,
.toast-leave-active {
  transition: all 0.22s var(--ease);
}
.toast-enter-from {
  opacity: 0;
  transform: translateX(24px);
}
.toast-leave-to {
  opacity: 0;
  transform: scale(0.96);
}
.toast-leave-active {
  position: absolute;
}
</style>
