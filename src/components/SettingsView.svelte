<!-- Preferences. Every change is applied and saved immediately. -->
<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';

  import { app } from '../lib/app.svelte';
  import { languages, t, type TranslationKey } from '../lib/i18n/index.svelte';
  import type { Settings } from '../lib/types';
  import { ui } from '../lib/ui.svelte';

  type NumberKey = {
    [K in keyof Settings]: Settings[K] extends number ? K : never;
  }[keyof Settings];

  const change = (values: Partial<Settings>) => ui.attempt(() => app.changeSettings(values));

  async function browse() {
    const path = await open({ directory: true, defaultPath: app.settings?.downloadFolder });
    if (path) await change({ downloadFolder: path });
  }
</script>

{#snippet number(key: NumberKey, label: TranslationKey, min: number, max: number)}
  <label class="row">
    <span>{t(label)}</span>
    <input
      type="number"
      {min}
      {max}
      value={app.settings?.[key]}
      onchange={async (event) => {
        const input = event.currentTarget;
        if (input.value !== '')
          await change({ [key]: Math.max(0, Math.round(input.valueAsNumber)) });
        // The engine may have corrected the value.
        input.value = String(app.settings?.[key]);
      }}
    />
  </label>
{/snippet}

{#if app.settings}
  {@const settings = app.settings}
  <div class="page">
    <header><h1>{t('nav.settings')}</h1></header>
    <div class="groups">
      <section class="card">
        <h2>{t('settings.appearance')}</h2>
        <label class="row">
          <span>{t('settings.language')}</span>
          <select
            value={settings.language}
            onchange={(event) => change({ language: event.currentTarget.value })}
          >
            <option value="auto">{t('settings.languageAuto')}</option>
            {#each languages as { code, name } (code)}<option value={code} lang={code}>
                {name}
              </option>{/each}
          </select>
        </label>
        <label class="row">
          <span>{t('settings.theme')}</span>
          <select
            value={settings.theme}
            onchange={(event) => change({ theme: event.currentTarget.value as Settings['theme'] })}
          >
            <option value="system">{t('settings.themeSystem')}</option>
            <option value="light">{t('settings.themeLight')}</option>
            <option value="dark">{t('settings.themeDark')}</option>
          </select>
        </label>
        <label class="check">
          <input
            type="checkbox"
            checked={settings.showHiddenFiles}
            onchange={(event) => change({ showHiddenFiles: event.currentTarget.checked })}
          />{t('settings.showHidden')}
        </label>
      </section>

      <section class="card">
        <h2>{t('settings.transfers')}</h2>
        {@render number('maxTransfers', 'settings.maxTransfers', 1, 10)}
        <label class="check">
          <input
            type="checkbox"
            checked={settings.preserveTimestamps}
            onchange={(event) => change({ preserveTimestamps: event.currentTarget.checked })}
          />{t('settings.preserveTimestamps')}
        </label>
      </section>

      <section class="card">
        <h2>{t('nav.downloads')}</h2>
        {@render number('maxDownloads', 'settings.maxDownloads', 1, 10)}
        {@render number('downloadConnections', 'downloads.connections', 1, 16)}
        <div class="row">
          <span id="default-folder">{t('settings.downloadFolder')}</span>
          <div class="with-button">
            <input readonly value={settings.downloadFolder} aria-labelledby="default-folder" />
            <button onclick={browse}>{t('common.browse')}</button>
          </div>
        </div>
      </section>

      <section class="card">
        <h2>{t('settings.network')}</h2>
        {@render number('downloadLimitKib', 'settings.downloadLimit', 0, 1073741824)}
        {@render number('uploadLimitKib', 'settings.uploadLimit', 0, 1073741824)}
        {@render number('maxRetries', 'settings.retries', 0, 99)}
        {@render number('timeoutSeconds', 'settings.timeout', 5, 600)}
      </section>
    </div>
    <p class="hint selectable">AUTEVICO Bytestream · {t('settings.version', app.version)}</p>
    <p class="hint selectable">{t('settings.license')}<br />{t('settings.warranty')}</p>
  </div>
{/if}

<style>
  .groups {
    max-width: 720px;
    margin-bottom: 16px;
  }
  section {
    display: grid;
    gap: 10px;
  }
  .row {
    display: grid;
    grid-template-columns: 1fr 300px;
    align-items: center;
    gap: 16px;
  }
</style>
