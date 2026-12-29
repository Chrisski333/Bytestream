<!-- Menu opened by a right click. Its content is set through `ui.menu`. -->
<script lang="ts">
  import { ui } from '../lib/ui.svelte';

  let width = $state(0);
  let height = $state(0);

  /** Moves the keyboard focus with the arrow keys. */
  function navigate(event: KeyboardEvent) {
    if (event.key === 'Escape' || event.key === 'Tab') {
      event.preventDefault();
      ui.menu = null;
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    event.preventDefault();
    const container = event.currentTarget as HTMLElement;
    const buttons = [...container.querySelectorAll<HTMLButtonElement>('button:enabled')];
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    buttons.at((index + step) % buttons.length)?.focus();
  }

  function focusFirst(element: HTMLElement) {
    element.querySelector<HTMLButtonElement>('button:enabled')?.focus();
  }
</script>

<svelte:window onblur={() => (ui.menu = null)} />

{#if ui.menu}
  <!-- Clicking anywhere else closes the menu. -->
  <div
    class="backdrop"
    role="presentation"
    onpointerdown={() => (ui.menu = null)}
    oncontextmenu={(event) => event.preventDefault()}
  ></div>
  <!-- Keep the menu inside of the window. -->
  <div
    {@attach focusFirst}
    class="menu"
    role="menu"
    tabindex="-1"
    bind:offsetWidth={width}
    bind:offsetHeight={height}
    style:left="{Math.min(ui.menu.x, window.innerWidth - width - 8)}px"
    style:top="{Math.min(ui.menu.y, window.innerHeight - height - 8)}px"
    onkeydown={navigate}
  >
    {#each ui.menu.items as item (item.label)}
      <button
        role="menuitem"
        class={{ warn: item.danger }}
        disabled={item.disabled}
        onclick={() => {
          ui.menu = null;
          item.action();
        }}
      >
        {item.label}
      </button>
    {/each}
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 20;
  }
  .menu {
    position: fixed;
    z-index: 21;
    display: grid;
    min-width: 180px;
    padding: 4px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
    box-shadow: var(--shadow);
  }
  button {
    justify-content: flex-start;
    border: 0;
    border-radius: 5px;
    background: none;
  }
  button:focus-visible {
    outline: none;
    background: var(--tint);
  }
  .warn {
    color: var(--danger);
  }
</style>
