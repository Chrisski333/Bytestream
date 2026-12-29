<!-- Dialog for adding one or several downloads. -->
<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';

  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { t } from '../lib/i18n/index.svelte';
  import { ui } from '../lib/ui.svelte';
  import Modal from './Modal.svelte';

  const { onclose }: { onclose: () => void } = $props();

  let text = $state('');
  let folder = $state(app.settings?.downloadFolder ?? '');
  let connections = $state(app.settings?.downloadConnections ?? 4);
  let fileName = $state('');
  let checksum = $state('');

  const urls = $derived(
    text
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line !== ''),
  );
  // Name and checksum can only belong to a single file.
  const single = $derived(urls.length <= 1);

  async function browse() {
    const path = await open({ directory: true, defaultPath: folder || undefined });
    if (path) folder = path;
  }

  async function submit() {
    const failed: string[] = [];
    for (const url of urls) {
      const added = await ui.attempt(() =>
        api.downloadAdd({
          url,
          folder,
          connections: connections || 1,
          fileName: single ? fileName : '',
          checksum: single ? checksum : '',
        }),
      );
      if (!added) failed.push(url);
    }
    // Keep only the faulty addresses, so that they can be corrected.
    if (failed.length === 0) onclose();
    else text = failed.join('\n');
  }
</script>

<Modal title={t('downloads.add')} width={560} {onclose} onsubmit={submit}>
  <label class="field">
    <span>{t('downloads.urls')}</span>
    <textarea
      rows="4"
      bind:value={text}
      placeholder="https://example.org/file.zip"
      spellcheck="false"></textarea>
  </label>
  <div class="field">
    <span id="folder-label">{t('downloads.folder')}</span>
    <div class="with-button">
      <input bind:value={folder} aria-labelledby="folder-label" spellcheck="false" />
      <button type="button" onclick={browse}>{t('common.browse')}</button>
    </div>
  </div>
  <div class="columns">
    <label class="field">
      <span>{t('downloads.fileName')} ({t('common.optional')})</span>
      <input bind:value={fileName} disabled={!single} spellcheck="false" />
    </label>
    <label class="field">
      <span>{t('downloads.connections')}</span>
      <input type="number" min="1" max="16" bind:value={connections} />
    </label>
  </div>
  <label class="field">
    <span>{t('downloads.checksum')} ({t('common.optional')})</span>
    <input bind:value={checksum} disabled={!single} spellcheck="false" autocomplete="off" />
  </label>
  {#snippet footer()}
    <button type="button" onclick={onclose}>{t('common.cancel')}</button>
    <button class="primary" disabled={urls.length === 0 || !folder.trim()}>
      {t('downloads.start')}
    </button>
  {/snippet}
</Modal>
