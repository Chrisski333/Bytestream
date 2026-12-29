<!--
  Table of files with sorting, multiple selection, keyboard control and dragging.

  Only the visible rows exist in the document, so folders with tens of thousands
  of files stay fast. This requires a fixed row height.
-->
<script lang="ts">
  import { formatPermissions, formatSize, formatTime } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import { isFolder, sortEntries, type SortKey } from '../lib/paths';
  import type { FileEntry } from '../lib/types';
  import { ui } from '../lib/ui.svelte';
  import Icon, { type IconName } from './Icon.svelte';

  interface Props {
    side: 'local' | 'remote';
    entries: readonly FileEntry[];
    /** Changes when another folder is shown; resets scrolling and selection. */
    folder: string;
    showPermissions: boolean;
    selected: FileEntry[];
    onopen: (entry: FileEntry) => void;
    onmenu: (event: MouseEvent, selected: FileEntry[]) => void;
    onkey: (event: KeyboardEvent, selected: FileEntry[]) => void;
    ondropfiles: (selected: FileEntry[]) => void;
  }
  let {
    side,
    entries,
    folder,
    showPermissions,
    selected = $bindable(),
    onopen,
    onmenu,
    onkey,
    ondropfiles,
  }: Props = $props();

  /** Height of a row in pixels; must match the style sheet. */
  const ROW = 26;
  /** Additional rows above and below the visible area. */
  const EXTRA = 8;

  let sortKey = $state<SortKey>('name');
  let ascending = $state(true);
  let scrollTop = $state(0);
  let viewHeight = $state(0);
  let body = $state<HTMLElement>();
  /** Names of the selected entries. */
  let names = $state.raw<ReadonlySet<string>>(new Set());
  /** Row with the keyboard focus and starting point of a range. */
  let cursor = $state(-1);
  let anchor = -1;

  const sorted = $derived(sortEntries(entries, sortKey, ascending, language()));
  const first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - EXTRA));
  const visible = $derived(sorted.slice(first, first + Math.ceil(viewHeight / ROW) + 2 * EXTRA));

  $effect(() => {
    selected = sorted.filter(({ name }) => names.has(name));
  });

  $effect(() => {
    // Only `folder` is tracked: a refresh keeps the selection.
    void folder;
    names = new Set();
    cursor = -1;
    anchor = -1;
    body?.scrollTo(0, 0);
  });

  const columns = $derived<[SortKey, string][]>([
    ['name', t('files.name')],
    ['size', t('files.size')],
    ['modified', t('files.modified')],
    ...(showPermissions ? ([['permissions', t('files.permissions')]] as [SortKey, string][]) : []),
  ]);

  function icon(entry: FileEntry): IconName {
    if (isFolder(entry.kind)) return 'folder';
    if (entry.kind === 'fileLink') return 'link';
    return entry.kind === 'file' ? 'file' : 'other';
  }

  function sortBy(key: SortKey) {
    ascending = key === sortKey ? !ascending : true;
    sortKey = key;
  }

  /** Selects a row; modifiers behave like in every file manager. */
  function select(index: number, range: boolean, toggle: boolean) {
    const entry = sorted[index];
    if (!entry) return;
    if (range && anchor >= 0) {
      const [from, to] = [Math.min(anchor, index), Math.max(anchor, index)];
      names = new Set(sorted.slice(from, to + 1).map(({ name }) => name));
    } else {
      anchor = index;
      if (toggle) {
        const next = new Set(names);
        if (!next.delete(entry.name)) next.add(entry.name);
        names = next;
      } else {
        names = new Set([entry.name]);
      }
    }
    cursor = index;
  }

  function currentSelection(): FileEntry[] {
    return sorted.filter(({ name }) => names.has(name));
  }

  function keydown(event: KeyboardEvent) {
    const page = Math.max(1, Math.floor(viewHeight / ROW) - 1);
    const targets: Record<string, number> = {
      ArrowDown: cursor + 1,
      ArrowUp: cursor - 1,
      PageDown: cursor + page,
      PageUp: cursor - page,
      Home: 0,
      End: sorted.length - 1,
    };
    const target = targets[event.key];
    if (target !== undefined) {
      event.preventDefault();
      const index = Math.max(0, Math.min(sorted.length - 1, target));
      select(index, event.shiftKey, false);
      // Scroll just far enough to make the row visible.
      if (index * ROW < scrollTop) body?.scrollTo(0, index * ROW);
      else if ((index + 1) * ROW > scrollTop + viewHeight) {
        body?.scrollTo(0, (index + 1) * ROW - viewHeight);
      }
    } else if (event.key === 'Enter' && sorted[cursor]) {
      event.preventDefault();
      onopen(sorted[cursor]!);
    } else if (event.key.toLowerCase() === 'a' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      names = new Set(sorted.map(({ name }) => name));
    } else {
      onkey(event, currentSelection());
    }
  }

  /**
   * Starts dragging after a small movement.
   *
   * Pointer events are used instead of HTML drag and drop, because the latter
   * does not work on Windows while dropping files from the desktop is enabled.
   */
  function pointerdown(event: PointerEvent, index: number) {
    if (event.button !== 0) return;
    const { clientX, clientY } = event;
    const move = (moved: PointerEvent) => {
      if (!ui.drag && Math.hypot(moved.clientX - clientX, moved.clientY - clientY) < 6) return;
      const entry = sorted[index];
      if (!ui.drag && entry && !names.has(entry.name)) select(index, false, false);
      const count = names.size;
      const label =
        count === 1 ? [...names][0]! : t('files.selected', count, '').replace(/, $/, '');
      ui.drag = { from: side, label, x: moved.clientX, y: moved.clientY };
    };
    const end = (ended: PointerEvent) => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', end);
      window.removeEventListener('pointercancel', end);
      if (!ui.drag) return;
      ui.drag = null;
      const target = document
        .elementFromPoint(ended.clientX, ended.clientY)
        ?.closest<HTMLElement>('[data-pane]');
      if (ended.type === 'pointerup' && target && target.dataset.pane !== side) {
        ondropfiles(currentSelection());
      }
    };
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
  }
</script>

<div
  class={['list', { wide: showPermissions }]}
  role="grid"
  aria-rowcount={sorted.length}
  aria-multiselectable="true"
>
  <div class="head" role="row">
    {#each columns as [key, label] (key)}
      <button
        role="columnheader"
        aria-sort={sortKey === key ? (ascending ? 'ascending' : 'descending') : 'none'}
        class={{ right: key === 'size' }}
        onclick={() => sortBy(key)}
      >
        {label}{#if sortKey === key}<span aria-hidden="true">{ascending ? '▴' : '▾'}</span>{/if}
      </button>
    {/each}
  </div>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="body"
    role="rowgroup"
    tabindex="0"
    bind:this={body}
    bind:clientHeight={viewHeight}
    onscroll={(event) => (scrollTop = event.currentTarget.scrollTop)}
    onkeydown={keydown}
    oncontextmenu={(event) => {
      event.preventDefault();
      onmenu(event, currentSelection());
    }}
    onclick={(event) => {
      // A click on the empty area below the rows clears the selection.
      if (event.target === event.currentTarget) names = new Set();
    }}
  >
    <div style:height="{sorted.length * ROW}px" class="space">
      {#each visible as entry, offset (entry.name)}
        {const index = $derived(first + offset)}
        <!-- The keyboard is handled by the surrounding element. Rows must not be
             focusable: they are removed while scrolling or changing the folder and
             would take the focus with them. -->
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
        <div
          class={['row', { selected: names.has(entry.name), cursor: index === cursor }]}
          role="row"
          aria-rowindex={index + 1}
          aria-selected={names.has(entry.name)}
          style:top="{index * ROW}px"
          onpointerdown={(event) => pointerdown(event, index)}
          onclick={(event) => select(index, event.shiftKey, event.ctrlKey || event.metaKey)}
          ondblclick={() => onopen(entry)}
          oncontextmenu={() => {
            if (!names.has(entry.name)) select(index, false, false);
          }}
        >
          <span class="name" role="gridcell" title={entry.name}>
            <i class={{ folder: isFolder(entry.kind) }}><Icon name={icon(entry)} /></i>
            <span class="truncate">{entry.name}</span>
          </span>
          <span class="right numeric" role="gridcell">{formatSize(entry.size, language())}</span>
          <span class="numeric truncate" role="gridcell">
            {formatTime(entry.modified, language())}
          </span>
          {#if showPermissions}
            <span class="mono" role="gridcell">{formatPermissions(entry.permissions)}</span>
          {/if}
        </div>
      {/each}
    </div>
  </div>
</div>

<style>
  .list {
    --grid: minmax(0, 1fr) 84px 132px;
    display: flex;
    flex: 1;
    flex-direction: column;
    min-height: 0;
  }
  .list.wide {
    --grid: minmax(0, 1fr) 84px 132px 88px;
  }
  .head,
  .row {
    display: grid;
    grid-template-columns: var(--grid);
    align-items: center;
    column-gap: 10px;
    padding: 0 10px;
  }
  .head {
    border-bottom: 1px solid var(--line);
    background: var(--sunken);
    /* Aligns the columns with the rows if there is a scroll bar. */
    scrollbar-gutter: stable;
    overflow: hidden;
  }
  .head button {
    justify-content: flex-start;
    min-width: 0;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: none;
    color: var(--muted);
    font-size: 12px;
  }
  .head button.right {
    justify-content: flex-end;
  }
  .body {
    position: relative;
    flex: 1;
    overflow-y: auto;
    scrollbar-gutter: stable;
  }
  .body:focus-visible {
    outline: none;
  }
  .space {
    position: relative;
    pointer-events: none;
  }
  .row {
    position: absolute;
    right: 0;
    left: 0;
    height: 26px;
    pointer-events: auto;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.selected {
    background: var(--tint);
  }
  .body:focus-visible .row.cursor {
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  .right {
    text-align: right;
  }
  .row > span:not(.name) {
    color: var(--muted);
    white-space: nowrap;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 7px;
    min-width: 0;
  }
  i {
    display: flex;
    color: var(--muted);
  }
  i.folder {
    color: var(--accent);
  }
  .mono {
    font-family: var(--mono);
    font-size: 11.5px;
  }
</style>
