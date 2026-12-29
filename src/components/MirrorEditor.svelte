<!-- Dialog for creating or changing a website copy. -->
<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { untrack } from 'svelte';

  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { t, type TranslationKey } from '../lib/i18n/index.svelte';
  import { joinPath, safeFolderName } from '../lib/paths';
  import type { MirrorProject } from '../lib/types';
  import { ui } from '../lib/ui.svelte';
  import Modal from './Modal.svelte';

  interface Props {
    /** `null` creates a new project. */
    original: MirrorProject | null;
    onclose: () => void;
  }
  const { original, onclose }: Props = $props();

  const separator = app.local?.separator ?? '/';
  const baseFolder = app.settings?.downloadFolder ?? '';

  // The dialog works on a copy; later changes of the original are irrelevant.
  let project = $state<MirrorProject>(
    untrack(() => original) ?? {
      id: '',
      name: '',
      startUrls: [],
      folder: '',
      scope: 'host',
      maxDepth: null,
      externalAssets: true,
      filters: [],
      maxFileMib: null,
      maxTotalMib: null,
      maxFiles: null,
      connections: 4,
      delayMs: 100,
      respectRobots: true,
      render: 'auto',
      userAgent: '',
      lastRun: null,
    },
  );
  let urls = $state(untrack(() => original?.startUrls.join('\n') ?? ''));
  let filters = $state(untrack(() => original?.filters.join('\n') ?? ''));

  const lines = (text: string) =>
    text
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line !== '');

  /** Suggestions derived from the first address until the user enters something. */
  const suggestedName = $derived(
    (lines(urls)[0] ?? '').replace(/^\w+:\/\//, '').replace(/[/?#].*$/, ''),
  );
  const suggestedFolder = $derived.by(() => {
    const name = project.name.trim() || suggestedName;
    return name && baseFolder ? joinPath(baseFolder, safeFolderName(name), separator) : '';
  });

  const scopes: [MirrorProject['scope'], TranslationKey][] = [
    ['folder', 'mirror.scopeFolder'],
    ['host', 'mirror.scopeHost'],
    ['domain', 'mirror.scopeDomain'],
    ['everywhere', 'mirror.scopeEverywhere'],
  ];

  const renderModes: [MirrorProject['render'], TranslationKey][] = [
    ['auto', 'mirror.renderAuto'],
    ['always', 'mirror.renderAlways'],
    ['off', 'mirror.renderOff'],
  ];

  async function browse() {
    const path = await open({ directory: true, defaultPath: project.folder || baseFolder });
    if (path) project.folder = path;
  }

  async function save(start: boolean) {
    const saved = await ui.attempt(async () => {
      const data = $state.snapshot(project);
      const { id } = await api.mirrorSave({
        ...data,
        startUrls: lines(urls),
        filters: lines(filters),
        name: data.name.trim() || suggestedName,
        folder: data.folder.trim() || suggestedFolder,
        connections: data.connections || 1,
        delayMs: data.delayMs || 0,
      });
      app.mirrors = await api.mirrorList();
      if (start) await api.mirrorStart(id);
    });
    if (saved) onclose();
  }
</script>

<Modal
  title={original ? t('mirror.edit') : t('mirror.new')}
  width={640}
  {onclose}
  onsubmit={() => save(true)}
>
  <label class="field">
    <span>{t('mirror.startUrls')}</span>
    <textarea rows="2" bind:value={urls} placeholder="https://example.org/" spellcheck="false"
    ></textarea>
  </label>
  <div class="columns">
    <label class="field">
      <span>{t('mirror.name')}</span>
      <input bind:value={project.name} placeholder={suggestedName} />
    </label>
    <div class="field">
      <span id="target-label">{t('mirror.folder')}</span>
      <div class="with-button">
        <input
          bind:value={project.folder}
          placeholder={suggestedFolder}
          aria-labelledby="target-label"
          spellcheck="false"
        />
        <button type="button" onclick={browse}>{t('common.browse')}</button>
      </div>
    </div>
    <label class="field">
      <span>{t('mirror.scope')}</span>
      <select bind:value={project.scope}>
        {#each scopes as [value, key] (value)}<option {value}>{t(key)}</option>{/each}
      </select>
    </label>
    <label class="field">
      <span>{t('mirror.depth')}</span>
      <input
        type="number"
        min="0"
        bind:value={project.maxDepth}
        placeholder={t('common.unlimited')}
      />
    </label>
  </div>
  <label class="check">
    <input type="checkbox" bind:checked={project.externalAssets} />{t('mirror.externalAssets')}
  </label>
  <label class="field">
    <span>{t('mirror.render')}</span>
    <select bind:value={project.render}>
      {#each renderModes as [value, key] (value)}<option {value}>{t(key)}</option>{/each}
    </select>
    <span class="hint">{t('mirror.renderHint')}</span>
  </label>
  <label class="field">
    <span>{t('mirror.filters')}</span>
    <textarea rows="3" bind:value={filters} placeholder={'-*.zip\n+*/docs/*.pdf'} spellcheck="false"
    ></textarea>
    <span class="hint">{t('mirror.filtersHint')}</span>
  </label>

  <h3>{t('mirror.limits')}</h3>
  <div class="three">
    <label class="field">
      <span>{t('mirror.maxFiles')}</span>
      <input
        type="number"
        min="1"
        bind:value={project.maxFiles}
        placeholder={t('common.unlimited')}
      />
    </label>
    <label class="field">
      <span>{t('mirror.maxFile')}</span>
      <input
        type="number"
        min="1"
        bind:value={project.maxFileMib}
        placeholder={t('common.unlimited')}
      />
    </label>
    <label class="field">
      <span>{t('mirror.maxTotal')}</span>
      <input
        type="number"
        min="1"
        bind:value={project.maxTotalMib}
        placeholder={t('common.unlimited')}
      />
    </label>
  </div>

  <h3>{t('mirror.politeness')}</h3>
  <div class="three">
    <label class="field">
      <span>{t('mirror.connections')}</span>
      <input type="number" min="1" max="16" bind:value={project.connections} />
    </label>
    <label class="field">
      <span>{t('mirror.delay')}</span>
      <input type="number" min="0" bind:value={project.delayMs} />
    </label>
    <label class="field">
      <span>{t('mirror.userAgent')}</span>
      <input
        bind:value={project.userAgent}
        placeholder="Bytestream/{app.version}"
        spellcheck="false"
      />
    </label>
  </div>
  <label class="check">
    <input type="checkbox" bind:checked={project.respectRobots} />{t('mirror.robots')}
  </label>

  {#snippet footer()}
    <button type="button" onclick={onclose}>{t('common.cancel')}</button>
    <button type="button" disabled={!urls.trim()} onclick={() => save(false)}>
      {t('common.save')}
    </button>
    <button class="primary" disabled={!urls.trim()}>{t('mirror.start')}</button>
  {/snippet}
</Modal>

<style>
  .three {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    align-items: end;
    gap: 12px;
  }
  h3 {
    margin-top: 4px;
    font-size: 13px;
    font-weight: 650;
  }
</style>
