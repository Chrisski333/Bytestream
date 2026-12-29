<!-- Main view: local files on the left, server on the right. -->
<script lang="ts">
  import { getCurrentWebview } from '@tauri-apps/api/webview';

  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { t } from '../lib/i18n/index.svelte';
  import { baseName, isFolder, joinPath } from '../lib/paths';
  import type { FileEntry } from '../lib/types';
  import { ui } from '../lib/ui.svelte';
  import BottomPanel from './BottomPanel.svelte';
  import FilePane from './FilePane.svelte';
  import Icon from './Icon.svelte';
  import QuickConnect from './QuickConnect.svelte';
  import SiteManager from './SiteManager.svelte';

  let showSites = $state(false);
  const session = $derived(app.activeSession);

  // --- Files dropped from the desktop ---------------------------------------------

  $effect(() => {
    const subscription = getCurrentWebview().onDragDropEvent(({ payload }) => {
      if (payload.type !== 'drop') return;
      // The position is given in physical pixels.
      const { x, y } = payload.position.toLogical(window.devicePixelRatio);
      const pane = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-pane]');
      if (pane?.dataset.pane !== 'remote') return;
      // Kind, size and time are determined by the engine.
      const sources = payload.paths.map((path) => ({
        path,
        name: baseName(path),
        kind: 'file' as const,
        size: null,
        modified: null,
      }));
      void app.uploadSources(sources);
    });
    return () => void subscription.then((unsubscribe) => unsubscribe());
  });

  // --- Local files ------------------------------------------------------------------

  const localPath = (entry: FileEntry) =>
    joinPath(app.local?.path ?? '', entry.name, app.local?.separator);

  /** Runs a change and shows its result, even if it only succeeded partly. */
  async function changeLocal(action: () => Promise<unknown>) {
    await ui.attempt(action);
    await app.refreshLocal();
  }

  function openLocal(entry: FileEntry) {
    if (isFolder(entry.kind)) void ui.attempt(() => app.openLocal(localPath(entry)));
    // Without connection there is nothing to transfer to, so open the file.
    else if (session) void app.upload([entry]);
    else void ui.attempt(() => api.localOpen(localPath(entry)));
  }

  async function createLocalFolder() {
    const folder = app.local?.path;
    const name = await ui.prompt(t('files.newFolder'), t('files.name'));
    if (folder && name) await changeLocal(() => api.localCreateDir(folder, name));
  }

  async function renameLocal(entry: FileEntry) {
    const folder = app.local?.path;
    const name = await ui.prompt(t('files.rename'), t('files.newName'), entry.name);
    if (folder && name && name !== entry.name) {
      await changeLocal(() => api.localRename(folder, entry.name, name));
    }
  }

  async function deleteLocal(entries: FileEntry[]) {
    const paths = entries.map(localPath);
    if (await ui.confirm(t('files.confirmDeleteLocal', entries.length), t('common.delete'))) {
      await changeLocal(() => api.localDelete(paths));
    }
  }

  function showPlaces(event: MouseEvent) {
    const { left, bottom } = (event.currentTarget as HTMLElement).getBoundingClientRect();
    ui.menu = {
      x: left,
      y: bottom + 4,
      items: app.places.map((path) => ({
        label: path,
        action: () => void ui.attempt(() => app.openLocal(path)),
      })),
    };
  }

  // --- Remote files -----------------------------------------------------------------

  const remotePath = (entry: FileEntry) => joinPath(session?.path ?? '/', entry.name);

  async function changeRemote(action: (id: string) => Promise<unknown>) {
    if (!session) return;
    await ui.attempt(() => action(session.id));
    await app.refreshRemote();
  }

  function openRemote(entry: FileEntry) {
    // On FTP servers the target of a link is unknown; the context menu offers
    // no "open" for it, but the path can be entered by hand.
    if (isFolder(entry.kind)) void ui.attempt(async () => session?.open(remotePath(entry)));
    else void app.download([entry]);
  }

  async function createRemoteFolder() {
    const folder = session?.path ?? '/';
    const name = await ui.prompt(t('files.newFolder'), t('files.name'));
    if (name) await changeRemote((id) => api.remoteCreateDir(id, joinPath(folder, name)));
  }

  async function renameRemote(entry: FileEntry) {
    const from = remotePath(entry);
    const folder = session?.path ?? '/';
    const name = await ui.prompt(t('files.rename'), t('files.newName'), entry.name);
    if (name && name !== entry.name) {
      await changeRemote((id) => api.remoteRename(id, from, joinPath(folder, name)));
    }
  }

  async function deleteRemote(entries: FileEntry[]) {
    const targets = entries.map((entry) => ({ path: remotePath(entry), kind: entry.kind }));
    if (await ui.confirm(t('files.confirmDeleteRemote', entries.length), t('common.delete'))) {
      await changeRemote((id) => api.remoteDelete(id, targets));
    }
  }

  async function changePermissions(entries: FileEntry[]) {
    const paths = entries.map(remotePath);
    const current = entries[0]?.permissions?.toString(8).padStart(3, '0') ?? '644';
    const text = await ui.prompt(
      t('files.changePermissions'),
      t('files.permissions'),
      current,
      t('files.permissionsHint'),
    );
    if (text === null) return;
    if (!/^[0-7]{3,4}$/.test(text)) {
      ui.showError({ code: 'invalidInput', detail: text });
      return;
    }
    await changeRemote((id) => api.remoteChmod(id, paths, parseInt(text, 8)));
  }
</script>

<svelte:window
  onkeydown={(event) => {
    if (event.key !== 'F5') return;
    // The web view would reload the whole user interface.
    event.preventDefault();
    void app.refreshLocal();
    void app.refreshRemote();
  }}
/>

<div class="view">
  <QuickConnect onsites={() => (showSites = true)} />

  {#if app.sessions.length > 0}
    <div class="tabs" role="tablist" aria-label={t('files.remote')}>
      {#each app.sessions as tab (tab.id)}
        <div class={['tab', { active: tab === session }]}>
          <button
            role="tab"
            aria-selected={tab === session}
            onclick={() => (app.activeSession = tab)}
          >
            <Icon name="server" size={14} />{tab.label}
          </button>
          <button
            class="icon"
            title={t('connect.disconnect')}
            aria-label="{t('connect.disconnect')}: {tab.label}"
            onclick={() => ui.attempt(() => app.disconnect(tab))}
          >
            <Icon name="close" size={12} />
          </button>
        </div>
      {/each}
    </div>
  {/if}

  <div class="panes">
    <FilePane
      side="local"
      title={t('files.local')}
      path={app.local?.path ?? ''}
      entries={app.local?.entries ?? []}
      loading={app.localLoading}
      canGoUp={Boolean(app.local?.parent)}
      canTransfer={session !== null}
      onpath={(path) => ui.attempt(() => app.openLocal(path))}
      onup={() => ui.attempt(() => app.openLocal(app.local?.parent ?? null))}
      onrefresh={() => app.refreshLocal()}
      onopen={openLocal}
      ontransfer={(entries) => app.upload(entries)}
      onnewfolder={createLocalFolder}
      onrename={renameLocal}
      ondelete={deleteLocal}
    >
      {#snippet tools()}
        <button
          class="icon"
          title={t('files.places')}
          aria-label={t('files.places')}
          onclick={showPlaces}
        >
          <Icon name="places" />
        </button>
      {/snippet}
    </FilePane>

    {#if session}
      {#key session.id}
        <FilePane
          side="remote"
          title={session.label}
          path={session.path}
          entries={session.entries}
          loading={session.loading}
          canGoUp={app.remoteParent() !== null}
          canTransfer={app.local !== null}
          onpath={(path) => ui.attempt(() => session.open(path || '/'))}
          onup={() => ui.attempt(() => session.open(app.remoteParent() ?? '/'))}
          onrefresh={() => app.refreshRemote()}
          onopen={openRemote}
          ontransfer={(entries) => app.download(entries)}
          onnewfolder={createRemoteFolder}
          onrename={renameRemote}
          ondelete={deleteRemote}
          onpermissions={changePermissions}
        />
      {/key}
    {:else}
      <section class="disconnected">
        <div class="placeholder">
          <Icon name="server" size={32} />
          <h2>{t('files.notConnected')}</h2>
          <p>{t('files.notConnectedHint')}</p>
        </div>
      </section>
    {/if}
  </div>

  <BottomPanel />
</div>

{#if showSites}<SiteManager onclose={() => (showSites = false)} />{/if}

<style>
  .view {
    display: flex;
    flex-direction: column;
    gap: 10px;
    height: 100%;
    padding: 10px 12px 12px;
  }
  .tabs {
    display: flex;
    gap: 4px;
    overflow-x: auto;
  }
  .tab {
    display: flex;
    align-items: center;
    border: 1px solid var(--line);
    border-radius: 6px;
  }
  .tab.active {
    border-color: var(--accent);
    background: var(--tint);
  }
  .tab button {
    border: 0;
    background: none;
  }
  .panes {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
    flex: 1;
    min-height: 0;
  }
  .disconnected {
    display: grid;
    border: 1px dashed var(--line);
    border-radius: 8px;
  }
</style>
