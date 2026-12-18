<script setup>
// Prompt / confirm dialogs driven by state.dialog (see askText/askConfirm).
import { ref, watch, nextTick } from 'vue'
import { state, closeDialog } from '../lib/store'
import Icon from './Icon.vue'

const input = ref(null)
const value = ref('')

watch(
  () => state.dialog,
  async (d) => {
    if (!d) return
    value.value = d.value || ''
    await nextTick()
    if (d.kind === 'prompt' && input.value) {
      input.value.focus()
      if (d.select) input.value.setSelectionRange(d.select[0], d.select[1])
      else input.value.select()
    }
  },
)

function ok() {
  const d = state.dialog
  if (!d) return
  closeDialog(d.kind === 'prompt' ? value.value.trim() : true)
}
function cancel() {
  const d = state.dialog
  if (d) closeDialog(d.kind === 'confirm' ? false : null)
}
</script>

<template>
  <transition name="fade">
    <div v-if="state.dialog" class="backdrop" @mousedown.self="cancel" @keydown.esc="cancel">
      <form class="dlg" @submit.prevent="ok">
        <h3>{{ state.dialog.title }}</h3>
        <p v-if="state.dialog.message" class="msg">{{ state.dialog.message }}</p>
        <template v-if="state.dialog.kind === 'prompt'">
          <label v-if="state.dialog.label" class="dim lbl">{{ state.dialog.label }}</label>
          <input ref="input" v-model="value" class="input" spellcheck="false" @keydown.esc.stop="cancel" />
        </template>
        <div v-if="state.dialog.kind === 'choice'" class="choices">
          <button
            v-for="(c, i) in state.dialog.choices"
            :key="c.value"
            type="button"
            class="choice"
            :class="{ primary: c.primary }"
            :autofocus="i === 0"
            @click="closeDialog(c.value)"
          >
            <span class="ic"><Icon :name="c.icon" :size="18" /></span>
            <span class="tx">
              <b>{{ c.label }}</b>
              <span class="dim">{{ c.hint }}</span>
            </span>
          </button>
        </div>
        <div class="row">
          <button type="button" class="btn" @click="cancel">Annulla</button>
          <button
            v-if="state.dialog.kind !== 'choice'"
            type="submit"
            class="btn primary"
            :class="{ dng: state.dialog.danger }"
            :disabled="state.dialog.kind === 'prompt' && !value.trim()"
            :autofocus="state.dialog.kind === 'confirm'"
          >
            {{ state.dialog.confirm }}
          </button>
        </div>
      </form>
    </div>
  </transition>
</template>

<style scoped>
.backdrop {
  position: fixed;
  inset: 0;
  z-index: 60;
  display: grid;
  place-items: center;
  background: rgba(5, 8, 14, 0.55);
  backdrop-filter: blur(3px);
}
.dlg {
  width: min(440px, calc(100vw - 40px));
  padding: 20px;
  border-radius: var(--radius-l);
  background: var(--surface-2);
  border: 1px solid var(--border-strong);
  box-shadow: var(--shadow);
  animation: pop 0.16s var(--ease);
}
@keyframes pop {
  from {
    opacity: 0;
    transform: translateY(8px) scale(0.98);
  }
}
h3 {
  margin: 0 0 8px;
  font-family: var(--font-display);
  font-size: 16px;
  font-weight: 650;
}
.msg {
  margin: 0 0 4px;
  color: var(--text-2);
  line-height: 1.5;
}
.lbl {
  display: block;
  margin: 2px 0 8px;
  font-size: 12px;
}
.input {
  width: 100%;
}
.row {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  margin-top: 18px;
}
.choices {
  display: flex;
  flex-direction: column;
  gap: 8px;
  margin-top: 14px;
}
.choice {
  display: flex;
  align-items: flex-start;
  gap: 12px;
  padding: 11px 12px;
  border-radius: var(--radius);
  border: 1px solid var(--border-strong);
  background: var(--surface);
  color: var(--text);
  text-align: left;
  cursor: pointer;
}
.choice:hover,
.choice:focus-visible {
  border-color: var(--accent);
  background: var(--hover);
  outline: none;
}
.choice.primary {
  border-color: color-mix(in srgb, var(--sync-strong) 70%, transparent);
  background: var(--tint-sync);
}
.choice .ic {
  flex: none;
  width: 32px;
  height: 32px;
  display: grid;
  place-items: center;
  border-radius: 8px;
  background: var(--surface-3);
  color: var(--text-2);
}
.choice.primary .ic {
  background: var(--sync-strong);
  color: var(--sync-ink);
}
.choice .tx {
  display: flex;
  flex-direction: column;
  gap: 2px;
  line-height: 1.35;
}
.choice .tx .dim {
  font-size: 12px;
}
.btn.primary.dng {
  background: var(--danger);
  box-shadow: 0 4px 14px rgba(255, 107, 122, 0.3);
}
</style>
