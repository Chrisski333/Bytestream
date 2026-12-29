<!-- The HTTP download manager. -->
<script lang="ts">
  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { formatDuration, formatSize, fraction } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import type { DownloadItem, DownloadState } from '../lib/types';
  import { errorText, ui } from '../lib/ui.svelte';
  import AddDownload from './AddDownload.svelte';
  import Icon from './Icon.svelte';
  import Progress from './Progress.svelte';

  let adding = $state(false);

  /** Newest first. */
  const items = $derived([...app.downloads.values()].reverse());
  const ids = (...states: DownloadState[]) =>
    items.filter(({ state }) => states.includes(state)).map(({ id }) => id);

  function details(item: DownloadItem): string {
    const size = (bytes: number) => formatSize(bytes, language());
    if (item.state === 'completed') return size(item.size ?? item.downloaded);
    const parts = [
      item.size === null ? size(item.downloaded) : `${size(item.downloaded)} / ${size(item.size)}`,
    ];
    if (item.state === 'running' && item.speed > 0) {
      parts.push(`${size(item.speed)}/s`);
      if (item.size !== null) {
        const rest = (item.size - item.downloaded) / item.speed;
        parts.push(t('queue.remaining', formatDuration(rest)));
      }
    }
    return parts.join(' · ');
  }

  async function remove(items: DownloadItem[]) {
    const [item] = items;
    // Only ask if data would be lost.
    if (item && item.state !== 'completed' && item.downloaded > 0) {
      if (!(await ui.confirm(t('downloads.confirmRemove', item.fileName), t('common.remove'))))
        return;
    }
    await ui.attempt(async () => {
      const removed = items.map(({ id }) => id);
      await api.downloadRemove(removed);
      for (const id of removed) app.downloads.delete(id);
    });
  }
</script>

<div class="page">
  <header>
    <h1>{t('nav.downloads')}</h1>
    {#if items.length > 0}
      {const active = $derived(ids('running', 'pending'))}
      {const stopped = $derived(ids('paused', 'failed'))}
      {const finished = $derived(items.filter(({ state }) => state === 'completed'))}
      <button disabled={active.length === 0} onclick={() => api.downloadPause(active)}>
        {t('queue.pauseAll')}
      </button>
      <button disabled={stopped.length === 0} onclick={() => api.downloadResume(stopped)}>
        {t('queue.resumeAll')}
      </button>
      <button disabled={finished.length === 0} onclick={() => remove(finished)}>
        {t('queue.clearFinished')}
      </button>
    {/if}
    <button class="primary" onclick={() => (adding = true)}>
      <Icon name="plus" />{t('downloads.add')}
    </button>
  </header>

  {#each items as item (item.id)}
    <article class="card">
      <div class="text">
        <h2 class="truncate" title={item.fileName}>{item.fileName}</h2>
        <p class="truncate hint selectable" title={item.url}>{item.url}</p>
      </div>
      <div class="actions">
        {#if item.state === 'completed'}
          <button onclick={() => ui.attempt(() => api.downloadOpen(item.id, false))}>
            {t('downloads.openFile')}
          </button>
          <button onclick={() => ui.attempt(() => api.downloadOpen(item.id, true))}>
            {t('downloads.openFolder')}
          </button>
        {:else if item.state === 'running' || item.state === 'pending'}
          <button onclick={() => api.downloadPause([item.id])}>
            <Icon name="pause" />{t('queue.pause')}
          </button>
        {:else}
          <button onclick={() => api.downloadResume([item.id])}>
            {#if item.state === 'failed'}
              <Icon name="retry" />{t('queue.retry')}
            {:else}
              <Icon name="play" />{t('queue.resume')}
            {/if}
          </button>
        {/if}
        <button
          class="icon"
          title={t('common.remove')}
          aria-label="{t('common.remove')}: {item.fileName}"
          onclick={() => remove([item])}
        >
          <Icon name="close" />
        </button>
      </div>
      <div class="progress">
        <Progress
          value={fraction(item.downloaded, item.size, item.state === 'completed')}
          active={item.state === 'running'}
          failed={item.state === 'failed'}
          label={item.fileName}
        />
      </div>
      <p class="numeric hint">{details(item)}</p>
      <p class={['state', { done: item.state === 'completed' }]}>{t(`state.${item.state}`)}</p>
      {#if item.error}
        <p class="wide error-text selectable">{errorText(item.error.code)} {item.error.detail}</p>
      {/if}
      {#if item.resumable === false && item.state === 'running'}
        <p class="wide hint">{t('downloads.notResumable')}</p>
      {/if}
    </article>
  {:else}
    <div class="placeholder">
      <Icon name="downloads" size={32} />
      <h2>{t('downloads.empty')}</h2>
      <p>{t('downloads.emptyHint')}</p>
    </div>
  {/each}
</div>

{#if adding}<AddDownload onclose={() => (adding = false)} />{/if}

<style>
  article {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 6px 14px;
  }
  .text {
    min-width: 0;
  }
  h2 {
    font-size: 13.5px;
  }
  .actions {
    display: flex;
    gap: 6px;
  }
  .progress,
  .wide {
    grid-column: 1 / -1;
  }
  .state {
    color: var(--muted);
    font-size: 12px;
    text-align: right;
  }
  .state.done {
    color: var(--ok);
  }
</style>
