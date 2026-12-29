<!-- Resizable area below the file lists with transfer queue and message log. -->
<script lang="ts">
  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { t, translateDynamic } from '../lib/i18n/index.svelte';
  import type { TransferState } from '../lib/types';
  import TransferTable from './TransferTable.svelte';

  let tab = $state<'queue' | 'log'>('queue');
  let height = $state(210);
  let logElement = $state<HTMLElement>();

  const open = $derived(
    [...app.transfers.values()].filter(({ state }) => state !== 'completed' && state !== 'skipped')
      .length,
  );

  /** Identifiers of all transfers in one of the given states. */
  const ids = (...states: TransferState[]) =>
    [...app.transfers.values()].filter(({ state }) => states.includes(state)).map(({ id }) => id);

  // Follow new messages unless the user has scrolled up to read older ones.
  let follow = true;
  $effect(() => {
    void app.log.length;
    if (follow && logElement) logElement.scrollTop = logElement.scrollHeight;
  });

  const clamp = (value: number) => Math.max(110, Math.min(window.innerHeight - 380, value));

  function resize(event: PointerEvent) {
    const handle = event.currentTarget as HTMLElement;
    const start = event.clientY + height;
    handle.setPointerCapture(event.pointerId);
    const move = (moved: PointerEvent) => (height = clamp(start - moved.clientY));
    handle.addEventListener('pointermove', move);
    handle.addEventListener(
      'lostpointercapture',
      () => handle.removeEventListener('pointermove', move),
      { once: true },
    );
  }
</script>

<section style:height="{height}px">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="handle"
    role="separator"
    tabindex="0"
    aria-orientation="horizontal"
    aria-valuenow={height}
    aria-label={t('queue.title')}
    onpointerdown={resize}
    onkeydown={(event) => {
      if (event.key === 'ArrowUp') height = clamp(height + 20);
      if (event.key === 'ArrowDown') height = clamp(height - 20);
    }}
  ></div>
  <header>
    <div role="tablist">
      <button role="tab" aria-selected={tab === 'queue'} onclick={() => (tab = 'queue')}>
        {t('queue.title')}{#if open > 0}<span class="count numeric">{open}</span>{/if}
      </button>
      <button role="tab" aria-selected={tab === 'log'} onclick={() => (tab = 'log')}>
        {t('log.title')}
      </button>
    </div>
    {#if tab === 'queue'}
      {const active = $derived(ids('running', 'pending'))}
      {const stopped = $derived(ids('paused', 'failed'))}
      {const finished = $derived(ids('completed', 'skipped'))}
      <button disabled={active.length === 0} onclick={() => api.transferPause(active)}>
        {t('queue.pauseAll')}
      </button>
      <button disabled={stopped.length === 0} onclick={() => app.resumeTransfers(stopped)}>
        {t('queue.resumeAll')}
      </button>
      <button disabled={finished.length === 0} onclick={() => api.transferRemove(finished)}>
        {t('queue.clearFinished')}
      </button>
    {:else}
      <button disabled={app.log.length === 0} onclick={() => (app.log = [])}>
        {t('log.clear')}
      </button>
    {/if}
  </header>
  {#if tab === 'queue'}
    <TransferTable />
  {:else}
    <div
      class="log selectable"
      role="log"
      bind:this={logElement}
      onscroll={({ currentTarget: e }) =>
        (follow = e.scrollHeight - e.scrollTop - e.clientHeight < 20)}
    >
      {#each app.log as line (line.id)}
        <div class={line.level}>
          <time class="numeric">{line.time.toLocaleTimeString()}</time>
          <span class="origin">{line.source}</span>
          <span>{translateDynamic(`log.${line.key}`, line.args)}</span>
        </div>
      {:else}
        <p>{t('log.empty')}</p>
      {/each}
    </div>
  {/if}
</section>

<style>
  section {
    position: relative;
    display: flex;
    flex: none;
    flex-direction: column;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
  }
  .handle {
    position: absolute;
    top: -9px;
    right: 0;
    left: 0;
    height: 9px;
    border-radius: 4px;
    cursor: row-resize;
    touch-action: none;
  }
  .handle:hover {
    background: var(--line);
  }
  header {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 5px 6px;
    border-bottom: 1px solid var(--line);
  }
  [role='tablist'] {
    display: flex;
    gap: 2px;
    margin-right: auto;
  }
  [role='tab'] {
    border-color: transparent;
    background: none;
    color: var(--muted);
  }
  [role='tab'][aria-selected='true'] {
    background: var(--tint);
    color: var(--text);
    font-weight: 600;
  }
  .count {
    padding: 0 6px;
    border-radius: 9px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 11px;
    font-weight: 600;
  }
  .log {
    flex: 1;
    padding: 6px 10px;
    overflow: auto;
  }
  .log div {
    display: grid;
    grid-template-columns: max-content max-content 1fr;
    gap: 12px;
    overflow-wrap: anywhere;
  }
  .log p,
  time,
  .origin {
    color: var(--muted);
  }
  .success span:last-child {
    color: var(--ok);
  }
  .error span:last-child {
    color: var(--danger);
  }
</style>
