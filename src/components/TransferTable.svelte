<!-- The transfer queue. Like the file lists it only renders visible rows. -->
<script lang="ts">
  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { formatDuration, formatSize, fraction } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import { baseName, folderOf } from '../lib/paths';
  import type { TransferItem } from '../lib/types';
  import { errorText } from '../lib/ui.svelte';
  import Icon from './Icon.svelte';
  import Progress from './Progress.svelte';

  /** Height of a row in pixels; must match the style sheet. */
  const ROW = 32;

  let scrollTop = $state(0);
  let viewHeight = $state(0);

  /** Unfinished items first, otherwise in the order of the queue. */
  const rank = { running: 0, failed: 1, pending: 2, paused: 2, completed: 3, skipped: 3 };
  const items = $derived(
    [...app.transfers.values()].sort((a, b) => rank[a.state] - rank[b.state] || a.id - b.id),
  );
  const first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - 4));
  const visible = $derived(items.slice(first, first + Math.ceil(viewHeight / ROW) + 8));

  function status(item: TransferItem): string {
    if (item.state === 'failed' && item.error) return errorText(item.error.code);
    if (item.state !== 'running') return t(`state.${item.state}`);
    if (item.speed === 0) return t('state.running');
    const speed = `${formatSize(item.speed, language())}/s`;
    if (item.size === null) return speed;
    const rest = formatDuration((item.size - item.transferred) / item.speed);
    return `${speed}, ${t('queue.remaining', rest)}`;
  }
</script>

{#if items.length === 0}
  <p class="empty">{t('queue.empty')}</p>
{:else}
  <div class="head">
    <span>{t('queue.source')}</span>
    <span>{t('queue.target')}</span>
    <span class="right">{t('files.size')}</span>
    <span>{t('queue.progress')}</span>
    <span>{t('queue.status')}</span>
  </div>
  <div
    class="body"
    bind:clientHeight={viewHeight}
    onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}
  >
    <div class="space" style:height="{items.length * ROW}px">
      {#each visible as item, offset (item.id)}
        {const upload = $derived(item.direction === 'upload')}
        {const source = $derived(upload ? item.localPath : item.remotePath)}
        {const target = $derived(upload ? item.remotePath : item.localPath)}
        <div class="row" style:top="{(first + offset) * ROW}px">
          <span class="source" title={source}>
            <Icon name={upload ? 'arrowRight' : 'arrowLeft'} />
            <span class="truncate">{baseName(source)}</span>
          </span>
          <span class="truncate muted" title={target}>{item.connection}: {folderOf(target)}</span>
          <span class="right numeric muted">{formatSize(item.size, language())}</span>
          <Progress
            value={fraction(item.transferred, item.size, item.state === 'completed')}
            active={item.state === 'running'}
            failed={item.state === 'failed'}
            label={baseName(source)}
          />
          <span
            class={[
              'truncate numeric',
              { 'error-text': item.state === 'failed', done: item.state === 'completed' },
            ]}
            title={item.error?.detail ?? ''}
          >
            {status(item)}
          </span>
          <span class="actions">
            {#if item.state === 'running' || item.state === 'pending'}
              <button
                class="icon"
                title={t('queue.pause')}
                aria-label={t('queue.pause')}
                onclick={() => api.transferPause([item.id])}
              >
                <Icon name="pause" />
              </button>
            {:else if item.state === 'paused' || item.state === 'failed'}
              {const label = $derived(
                item.state === 'failed' ? t('queue.retry') : t('queue.resume'),
              )}
              <button
                class="icon"
                title={label}
                aria-label={label}
                onclick={() => app.resumeTransfers([item.id])}
              >
                <Icon name={item.state === 'failed' ? 'retry' : 'play'} />
              </button>
            {/if}
            <button
              class="icon"
              title={t('common.remove')}
              aria-label={t('common.remove')}
              onclick={() => api.transferRemove([item.id])}
            >
              <Icon name="close" />
            </button>
          </span>
        </div>
      {/each}
    </div>
  </div>
{/if}

<style>
  .head,
  .row {
    display: grid;
    grid-template-columns: minmax(0, 1.2fr) minmax(0, 1.3fr) 80px 120px minmax(0, 1fr) 60px;
    align-items: center;
    gap: 12px;
    padding: 0 10px;
  }
  .head {
    min-height: 26px;
    border-bottom: 1px solid var(--line);
    background: var(--sunken);
    color: var(--muted);
    font-size: 12px;
    scrollbar-gutter: stable;
    overflow: hidden;
  }
  .body {
    flex: 1;
    overflow-y: auto;
    scrollbar-gutter: stable;
  }
  .space {
    position: relative;
  }
  .row {
    position: absolute;
    right: 0;
    left: 0;
    height: 32px;
  }
  .row:hover {
    background: var(--hover);
  }
  .source {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }
  .muted {
    color: var(--muted);
  }
  .right {
    text-align: right;
  }
  .done {
    color: var(--ok);
  }
  .actions {
    display: flex;
    justify-content: flex-end;
  }
  .empty {
    margin: auto;
    padding: 12px;
    color: var(--muted);
    text-align: center;
  }
</style>
