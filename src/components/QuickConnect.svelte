<!-- Input line for connecting without saving a site. -->
<script lang="ts">
  import { app } from '../lib/app.svelte';
  import { defaultPort, newParams, protocols } from '../lib/connection';
  import { t } from '../lib/i18n/index.svelte';
  import Icon from './Icon.svelte';

  const { onsites }: { onsites: () => void } = $props();

  let params = $state(newParams());
  // `null` while the field is empty; then the default port is used.
  let port = $state<number | null>(null);

  async function connect() {
    const connected = await app.connect({ ...$state.snapshot(params), port: port ?? 0 }, null);
    // Do not keep the password in memory longer than necessary.
    if (connected) params.password = '';
  }
</script>

<form
  onsubmit={(event) => {
    event.preventDefault();
    void connect();
  }}
>
  <button type="button" onclick={onsites}><Icon name="server" />{t('sites.title')}</button>
  <label class="field protocol">
    <span>{t('connect.protocol')}</span>
    <select bind:value={params.protocol}>
      {#each protocols as { value, label } (value)}<option {value}>{t(label)}</option>{/each}
    </select>
  </label>
  <label class="field host">
    <span>{t('connect.host')}</span>
    <input
      bind:value={params.host}
      placeholder="ftp.example.org"
      spellcheck="false"
      autocomplete="off"
    />
  </label>
  <label class="field port">
    <span>{t('connect.port')}</span>
    <input
      type="number"
      min="1"
      max="65535"
      bind:value={port}
      placeholder={String(defaultPort(params.protocol))}
    />
  </label>
  <label class="field">
    <span>{t('connect.username')}</span>
    <input
      bind:value={params.username}
      placeholder={params.protocol === 'sftp' ? '' : 'anonymous'}
      spellcheck="false"
      autocomplete="off"
    />
  </label>
  <label class="field">
    <span>{t('connect.password')}</span>
    <input type="password" bind:value={params.password} autocomplete="off" />
  </label>
  <button class="primary" disabled={app.connecting || !params.host.trim()}>
    {app.connecting ? t('connect.connecting') : t('connect.connect')}
  </button>
</form>
{#if params.protocol === 'ftp'}
  <p class="warning"><Icon name="warning" />{t('connect.insecure')}</p>
{/if}

<style>
  form {
    display: flex;
    align-items: flex-end;
    gap: 8px;
  }
  .field {
    flex: 1;
  }
  .protocol {
    flex: 0 0 184px;
  }
  .host {
    flex: 1.5;
  }
  .port {
    flex: 0 0 72px;
  }
  .warning {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--danger);
    font-size: 12px;
  }
</style>
