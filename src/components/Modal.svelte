<!-- Dialog window. The native <dialog> element provides focus handling and Esc. -->
<script lang="ts">
  import type { Snippet } from 'svelte';

  interface Props {
    title: string;
    width?: number;
    onclose: () => void;
    /** Called when the form is submitted by Enter or the primary button. */
    onsubmit?: () => void;
    children: Snippet;
    footer: Snippet;
  }
  const { title, width = 460, onclose, onsubmit, children, footer }: Props = $props();

  function open(dialog: HTMLDialogElement) {
    dialog.showModal();
  }
</script>

<dialog
  {@attach open}
  style:width="{width}px"
  aria-label={title}
  oncancel={(event) => {
    // The owner decides whether the dialog disappears.
    event.preventDefault();
    onclose();
  }}
>
  <form
    novalidate
    onsubmit={(event) => {
      event.preventDefault();
      onsubmit?.();
    }}
  >
    <h2>{title}</h2>
    <div class="content">{@render children()}</div>
    <footer>{@render footer()}</footer>
  </form>
</dialog>

<style>
  dialog {
    max-width: calc(100vw - 40px);
    max-height: calc(100vh - 40px);
    padding: 0;
    border: 1px solid var(--line);
    border-radius: 10px;
    background: var(--panel);
    color: var(--text);
    box-shadow: var(--shadow);
  }
  dialog::backdrop {
    background: rgb(5 20 25 / 0.45);
  }
  form {
    display: flex;
    flex-direction: column;
    max-height: calc(100vh - 42px);
  }
  h2 {
    padding: 16px 18px 10px;
  }
  .content {
    display: grid;
    gap: 12px;
    padding: 2px 18px 16px;
    overflow: auto;
  }
  footer {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    padding: 12px 18px;
    border-top: 1px solid var(--line);
    background: var(--sunken);
  }
</style>
