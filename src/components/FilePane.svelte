<!-- One half of the file view: path bar, file list and status line. -->
<script lang="ts">
  import type { Snippet } from 'svelte';

  import { formatSize } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import { isFolder } from '../lib/paths';
  import type { FileEntry } from '../lib/types';
  import { ui } from '../lib/ui.svelte';
  import FileList from './FileList.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    side: 'local' | 'remote';
    title: string;
    path: string;
    entries: readonly FileEntry[];
    loading: boolean;
    canGoUp: boolean;
    canTransfer: boolean;
    onpath: (path: string) => void;
    onup: () => void;
    onrefresh: () => void;
    onopen: (entry: FileEntry) => void;
    ontransfer: (entries: FileEntry[]) => void;
    onnewfolder: () => void;
    onrename: (entry: FileEntry) => void;
    ondelete: (entries: FileEntry[]) => void;
    /** Only servers offer changing permissions here. */
    onpermissions?: (entries: FileEntry[]) => void;
    /** Additional buttons in the path bar. */
    tools?: Snippet;
  }
  const {
    side,
    title,
    path,
    entries,
    loading,
    canGoUp,
    canTransfer,
    onpath,
    onup,
    onrefresh,
    onopen,
    ontransfer,
    onnewfolder,
    onrename,
    ondelete,
    onpermissions,
    tools,
  }: Props = $props();

  let selected = $state.raw<FileEntry[]>([]);
  let input = $state('');
  $effect(() => {
    input = path;
  });

  const transferLabel = $derived(side === 'local' ? t('files.upload') : t('files.download'));
  const isDropTarget = $derived(ui.drag !== null && ui.drag.from !== side);

  const summary = $derived.by(() => {
    const total = (list: readonly FileEntry[]) =>
      formatSize(
        list.reduce((sum, { size }) => sum + (size ?? 0), 0),
        language(),
      );
    if (selected.length > 0) return t('files.selected', selected.length, total(selected));
    const folders = entries.filter(({ kind }) => isFolder(kind)).length;
    return t('files.summary', folders, entries.length - folders, total(entries));
  });

  function openMenu(event: MouseEvent, chosen: FileEntry[]) {
    const [entry] = chosen;
    const single = chosen.length === 1 && entry !== undefined;
    ui.menu = {
      x: event.clientX,
      y: event.clientY,
      items: entry
        ? [
            {
              label: transferLabel,
              action: () => ontransfer(chosen),
              disabled: !canTransfer,
            },
            ...(single && (isFolder(entry.kind) || side === 'local')
              ? [{ label: t('files.open'), action: () => onopen(entry) }]
              : []),
            { label: t('files.rename'), action: () => onrename(entry), disabled: !single },
            ...(onpermissions
              ? [{ label: t('files.changePermissions'), action: () => onpermissions(chosen) }]
              : []),
            { label: t('common.delete'), action: () => ondelete(chosen), danger: true },
          ]
        : [
            { label: t('files.newFolder'), action: onnewfolder },
            { label: t('files.refresh'), action: onrefresh },
          ],
    };
  }

  function keydown(event: KeyboardEvent, chosen: FileEntry[]) {
    const [entry] = chosen;
    const actions: Record<string, (() => void) | undefined> = {
      Backspace: canGoUp ? onup : undefined,
      F2: entry && chosen.length === 1 ? () => onrename(entry) : undefined,
      Delete: entry ? () => ondelete(chosen) : undefined,
    };
    const action = actions[event.key];
    if (action) {
      event.preventDefault();
      action();
    }
  }
</script>

<section class={['pane', { target: isDropTarget }]} data-pane={side} aria-label={title}>
  <div class="bar">
    <button
      class="icon"
      title={t('files.up')}
      aria-label={t('files.up')}
      disabled={!canGoUp}
      onclick={onup}
    >
      <Icon name="up" />
    </button>
    <form
      onsubmit={(event) => {
        event.preventDefault();
        onpath(input.trim());
      }}
    >
      <input
        bind:value={input}
        aria-label="{title}: {t('files.path')}"
        spellcheck="false"
        autocomplete="off"
        onblur={() => (input = path)}
      />
    </form>
    {@render tools?.()}
    <button
      class="icon"
      title={t('files.refresh')}
      aria-label={t('files.refresh')}
      onclick={onrefresh}
    >
      <span class={['refresh', { loading }]}><Icon name="refresh" /></span>
    </button>
    <button
      class="icon"
      title={t('files.newFolder')}
      aria-label={t('files.newFolder')}
      onclick={onnewfolder}
    >
      <Icon name="newFolder" />
    </button>
    <button disabled={!canTransfer || selected.length === 0} onclick={() => ontransfer(selected)}>
      {#if side === 'remote'}<Icon name="arrowLeft" />{/if}
      {transferLabel}
      {#if side === 'local'}<Icon name="arrowRight" />{/if}
    </button>
  </div>
  <FileList
    {side}
    {entries}
    folder={path}
    showPermissions={side === 'remote'}
    bind:selected
    {onopen}
    onmenu={openMenu}
    onkey={keydown}
    ondropfiles={(chosen) => canTransfer && ontransfer(chosen)}
  />
  {#if entries.length === 0 && !loading}
    <p class="empty">{t('files.empty')}</p>
  {/if}
  <footer class="numeric" aria-live="polite">{loading ? t('common.loading') : summary}</footer>
</section>

<style>
  .pane {
    position: relative;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: var(--panel);
    overflow: hidden;
  }
  .target {
    outline: 2px dashed var(--accent);
    outline-offset: -3px;
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 6px;
    border-bottom: 1px solid var(--line);
  }
  form {
    flex: 1;
    min-width: 60px;
  }
  .empty {
    position: absolute;
    top: 50%;
    right: 0;
    left: 0;
    color: var(--muted);
    text-align: center;
    pointer-events: none;
  }
  footer {
    padding: 4px 10px;
    border-top: 1px solid var(--line);
    background: var(--sunken);
    color: var(--muted);
    font-size: 12px;
  }
  .refresh {
    display: flex;
  }
  .loading {
    animation: spin 0.9s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(1turn);
    }
  }
</style>
