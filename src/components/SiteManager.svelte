<!-- Dialog for managing saved servers. -->
<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';

  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { defaultPort, newSite, protocols } from '../lib/connection';
  import { t } from '../lib/i18n/index.svelte';
  import type { Site } from '../lib/types';
  import { ui } from '../lib/ui.svelte';
  import Icon from './Icon.svelte';
  import Modal from './Modal.svelte';

  const { onclose }: { onclose: () => void } = $props();

  /** Creates an editable copy; the password field always starts empty. */
  const editable = (site: Site): Site => ({ ...site, params: { ...site.params, password: '' } });

  const [firstSite] = app.sites;
  let site = $state<Site>(firstSite ? editable(firstSite) : newSite());
  // Port 0 is displayed as an empty field.
  let port = $state<number | null>(firstSite?.params.port ?? null);

  const groups = $derived([...new Set(app.sites.map(({ group }) => group))]);
  const isSftp = $derived(site.params.protocol === 'sftp');

  function edit(chosen: Site) {
    site = editable(chosen);
    port = chosen.params.port || null;
  }

  /** Saves the form and returns the stored site. */
  async function save(): Promise<Site | null> {
    let saved: Site | null = null;
    await ui.attempt(async () => {
      const data = $state.snapshot(site);
      // A key file is meaningless for other protocols.
      if (data.params.protocol !== 'sftp') data.params.keyFile = '';
      data.params.port = port ?? 0;
      if (!data.name.trim()) data.name = data.params.host;
      saved = await api.siteSave(data);
      app.sites = await api.sitesList();
      edit(saved);
    });
    return saved;
  }

  async function connect() {
    // If the password is not to be saved it still is needed for this connection.
    const password = site.params.password ?? '';
    const saved = await save();
    if (!saved) return;
    // Closed first, because questions about the server need the space.
    onclose();
    await app.connect({ ...saved.params, password }, saved);
  }

  async function remove() {
    if (!(await ui.confirm(t('sites.confirmDelete', site.name), t('common.delete')))) return;
    await ui.attempt(async () => {
      await api.siteDelete(site.id);
      app.sites = await api.sitesList();
      const [next] = app.sites;
      edit(next ?? newSite());
    });
  }

  async function chooseKey() {
    const path = await open({ multiple: false });
    if (path) site.params.keyFile = path;
  }

  async function chooseFolder() {
    const path = await open({ directory: true, defaultPath: site.localFolder || undefined });
    if (path) site.localFolder = path;
  }
</script>

<Modal title={t('sites.title')} width={820} {onclose} onsubmit={connect}>
  <div class="layout">
    <nav>
      <button type="button" onclick={() => edit(newSite())}>
        <Icon name="plus" />{t('sites.new')}
      </button>
      <div class="sites">
        {#each groups as group (group)}
          {#if group}<h3>{group}</h3>{/if}
          {#each app.sites.filter((s) => s.group === group) as entry (entry.id)}
            <button
              type="button"
              class={['site', { active: entry.id === site.id }]}
              aria-current={entry.id === site.id}
              onclick={() => edit(entry)}
              ondblclick={connect}
            >
              <span class="truncate">{entry.name}</span>
            </button>
          {/each}
        {:else}
          <p class="hint">{t('sites.empty')}</p>
        {/each}
      </div>
    </nav>
    <div class="form">
      <div class="columns">
        <label class="field">
          <span>{t('sites.name')}</span>
          <input bind:value={site.name} placeholder={site.params.host} />
        </label>
        <label class="field">
          <span>{t('sites.group')} ({t('common.optional')})</span>
          <input bind:value={site.group} list="site-groups" />
          <datalist id="site-groups">
            {#each groups as group (group)}<option value={group}></option>{/each}
          </datalist>
        </label>
      </div>
      <div class="server">
        <label class="field">
          <span>{t('connect.protocol')}</span>
          <select bind:value={site.params.protocol} onchange={() => (port = null)}>
            {#each protocols as { value, label } (value)}<option {value}>{t(label)}</option>{/each}
          </select>
        </label>
        <label class="field">
          <span>{t('connect.host')}</span>
          <input bind:value={site.params.host} spellcheck="false" autocomplete="off" />
        </label>
        <label class="field">
          <span>{t('connect.port')}</span>
          <input
            type="number"
            min="1"
            max="65535"
            bind:value={port}
            placeholder={String(defaultPort(site.params.protocol))}
          />
        </label>
      </div>
      {#if site.params.protocol === 'ftp'}<p class="error-text">{t('connect.insecure')}</p>{/if}
      <div class="columns">
        <label class="field">
          <span>{t('connect.username')}</span>
          <input bind:value={site.params.username} spellcheck="false" autocomplete="off" />
        </label>
        <label class="field">
          <span>{isSftp ? t('sites.passphrase') : t('connect.password')}</span>
          <input
            type="password"
            bind:value={site.params.password}
            autocomplete="off"
            placeholder={site.id && site.savePassword ? t('sites.passwordStored') : ''}
          />
        </label>
      </div>
      <label class="check">
        <input type="checkbox" bind:checked={site.savePassword} />{t('sites.savePassword')}
      </label>
      {#if isSftp}
        <div class="field">
          <span id="key-label">{t('sites.keyFile')} ({t('common.optional')})</span>
          <div class="with-button">
            <input
              bind:value={site.params.keyFile}
              aria-labelledby="key-label"
              spellcheck="false"
            />
            <button type="button" onclick={chooseKey}>{t('common.browse')}</button>
          </div>
        </div>
      {/if}
      <div class="columns">
        <div class="field">
          <span id="local-label">{t('sites.localFolder')}</span>
          <div class="with-button">
            <input bind:value={site.localFolder} aria-labelledby="local-label" spellcheck="false" />
            <button type="button" onclick={chooseFolder}>{t('common.browse')}</button>
          </div>
        </div>
        <label class="field">
          <span>{t('sites.remoteFolder')}</span>
          <input bind:value={site.remoteFolder} spellcheck="false" />
        </label>
      </div>
      {#if !isSftp}
        <div class="columns">
          <label class="field">
            <span>{t('sites.encoding')}</span>
            <select bind:value={site.params.encoding}>
              <option value="utf8">UTF-8</option>
              <option value="windows1252">Windows-1252</option>
            </select>
          </label>
          <div class="checks">
            <label class="check">
              <input type="checkbox" bind:checked={site.params.activeMode} />{t('sites.activeMode')}
            </label>
            <label class="check">
              <input type="checkbox" bind:checked={site.params.listHidden} />{t('sites.listHidden')}
            </label>
          </div>
        </div>
      {/if}
      <label class="field">
        <span>{t('sites.notes')}</span>
        <textarea rows="2" bind:value={site.notes}></textarea>
      </label>
    </div>
  </div>
  {#snippet footer()}
    {#if site.id}
      <button type="button" class="danger delete" onclick={remove}>{t('common.delete')}</button>
    {/if}
    <button type="button" onclick={onclose}>{t('common.close')}</button>
    <button type="button" disabled={!site.params.host.trim()} onclick={save}>
      {t('common.save')}
    </button>
    <button class="primary" disabled={!site.params.host.trim() || app.connecting}>
      {t('connect.connect')}
    </button>
  {/snippet}
</Modal>

<style>
  .layout {
    display: grid;
    grid-template-columns: 200px 1fr;
    gap: 18px;
    min-height: 380px;
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
  }
  .sites {
    flex: 1;
    padding: 4px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--sunken);
    overflow: auto;
  }
  .sites p {
    padding: 6px;
  }
  h3 {
    padding: 8px 8px 2px;
    color: var(--muted);
    font-size: 12px;
    font-weight: 600;
  }
  .site {
    justify-content: flex-start;
    width: 100%;
    border-color: transparent;
    background: none;
  }
  .site.active {
    background: var(--tint);
  }
  .form {
    display: grid;
    gap: 12px;
    align-content: start;
    min-width: 0;
  }
  .server {
    display: grid;
    grid-template-columns: 170px 1fr 80px;
    gap: 12px;
  }
  .checks {
    display: grid;
    align-content: end;
    gap: 6px;
  }
  .delete {
    margin-right: auto;
  }
</style>
