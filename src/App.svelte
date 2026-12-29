<!-- Frame of the program: navigation, active view, dialogs and notifications. -->
<script lang="ts">
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { onMount } from 'svelte';

  import ContextMenu from './components/ContextMenu.svelte';
  import Dialogs from './components/Dialogs.svelte';
  import DownloadsView from './components/DownloadsView.svelte';
  import FilesView from './components/FilesView.svelte';
  import Icon from './components/Icon.svelte';
  import SettingsView from './components/SettingsView.svelte';
  import WebsitesView from './components/WebsitesView.svelte';
  import { app, type View } from './lib/app.svelte';
  import { t } from './lib/i18n/index.svelte';
  import { ui } from './lib/ui.svelte';

  const views: View[] = ['files', 'downloads', 'websites', 'settings'];

  /** Number of running jobs per view. */
  const counts = $derived<Partial<Record<View, number>>>({
    files: [...app.transfers.values()].filter(({ state }) => state === 'running').length,
    downloads: [...app.downloads.values()].filter(({ state }) => state === 'running').length,
    websites: [...app.mirrorProgress.values()].filter(({ state }) => state === 'running').length,
  });

  onMount(() => {
    void ui.attempt(() => app.start());
    const subscription = getCurrentWindow().onCloseRequested(async (event) => {
      if (app.isBusy() && !(await ui.confirm(t('app.confirmClose'), t('common.close')))) {
        event.preventDefault();
      }
    });
    return () => void subscription.then((unsubscribe) => unsubscribe());
  });
</script>

<!-- The menu of the web view ("Reload", "Back") makes no sense in a program.
     It stays available for text fields, where it offers copy and paste. -->
<svelte:document
  oncontextmenu={(event) => {
    const target = event.target as Element;
    if (!target.closest('input, textarea, .selectable')) event.preventDefault();
  }}
/>

{#if app.settings}
  <div class="frame">
    <nav>
      <p class="brand"><small>AUTEVICO</small>Bytestream</p>
      {#each views as view (view)}
        <button
          class={{ active: app.view === view }}
          aria-current={app.view === view ? 'page' : undefined}
          onclick={() => (app.view = view)}
        >
          <Icon name={view} />{t(`nav.${view}`)}
          {#if counts[view]}<span class="count numeric">{counts[view]}</span>{/if}
        </button>
      {/each}
    </nav>
    <main>
      <!-- Stays in memory, so that scroll positions and selections survive. -->
      <div class="files" hidden={app.view !== 'files'}><FilesView /></div>
      {#if app.view === 'downloads'}<DownloadsView />{/if}
      {#if app.view === 'websites'}<WebsitesView />{/if}
      {#if app.view === 'settings'}<SettingsView />{/if}
    </main>
  </div>
{/if}

<Dialogs />
<ContextMenu />

{#if ui.drag}
  <div class="drag" style:left="{ui.drag.x + 12}px" style:top="{ui.drag.y + 12}px">
    {ui.drag.label}
  </div>
{/if}

<!-- A popover is displayed above modal dialogs. Showing it again for every new
     message moves it in front of dialogs opened in the meantime. -->
{#if ui.toasts.length > 0}
  <div
    class="toasts"
    popover="manual"
    role="alert"
    {@attach (element) => {
      void ui.toasts.length;
      element.hidePopover();
      element.showPopover();
    }}
  >
    {#each ui.toasts as toast (toast.id)}
      <div class="toast">
        <Icon name="warning" />
        <div class="selectable">
          <p>{toast.title}</p>
          {#if toast.detail}<p class="hint">{toast.detail}</p>{/if}
        </div>
        <button class="icon" aria-label={t('common.close')} onclick={() => ui.dismiss(toast.id)}>
          <Icon name="close" />
        </button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .frame {
    display: grid;
    grid-template-columns: 172px minmax(0, 1fr);
    height: 100%;
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 14px 10px;
    border-right: 1px solid var(--line);
    background: var(--panel);
  }
  .brand {
    padding: 0 8px 14px;
    font-size: 18px;
    font-weight: 650;
    line-height: 1.2;
  }
  .brand small {
    display: block;
    color: var(--accent);
    font-size: 11px;
    letter-spacing: 0.08em;
  }
  nav button {
    justify-content: flex-start;
    gap: 9px;
    min-height: 34px;
    padding: 0 8px;
    border-color: transparent;
    background: none;
  }
  nav button.active {
    background: var(--tint);
    font-weight: 600;
  }
  .count {
    margin-left: auto;
    padding: 0 6px;
    border-radius: 9px;
    background: var(--flow);
    /* Dark text on amber is readable in both colour schemes. */
    color: #1d1300;
    font-size: 11px;
    font-weight: 600;
  }
  main {
    min-width: 0;
    height: 100%;
    overflow: hidden;
  }
  .files {
    height: 100%;
  }
  .files[hidden] {
    display: none;
  }
  .drag {
    position: fixed;
    z-index: 30;
    max-width: 260px;
    padding: 4px 10px;
    border-radius: 6px;
    background: var(--accent);
    color: var(--on-accent);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    pointer-events: none;
  }
  .toasts {
    position: fixed;
    inset: auto 16px 16px auto;
    display: grid;
    gap: 8px;
    width: 380px;
    /* WebKitGTK stretches popovers to the window height by default. */
    height: auto;
    margin: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--text);
    overflow: visible;
  }
  .toast {
    display: grid;
    grid-template-columns: auto 1fr auto;
    gap: 10px;
    padding: 10px 10px 10px 12px;
    border: 1px solid var(--danger);
    border-radius: 8px;
    background: var(--panel);
    box-shadow: var(--shadow);
    overflow-wrap: anywhere;
  }
  .toast > :global(svg) {
    margin-top: 2px;
    color: var(--danger);
  }
</style>
