<!-- List of website copies. -->
<script lang="ts">
  import { api } from '../lib/api';
  import { app } from '../lib/app.svelte';
  import { formatSize, formatTime } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import type { MirrorProject } from '../lib/types';
  import { errorText, ui } from '../lib/ui.svelte';
  import Icon from './Icon.svelte';
  import MirrorEditor from './MirrorEditor.svelte';
  import Progress from './Progress.svelte';

  /** Project being edited; `null` for a new one, `undefined` if closed. */
  let editing = $state.raw<MirrorProject | null | undefined>();

  function startLabel(project: MirrorProject) {
    if (!project.lastRun) return t('mirror.start');
    return project.lastRun.complete ? t('mirror.update') : t('mirror.continue');
  }

  async function remove(project: MirrorProject) {
    if (!(await ui.confirm(t('mirror.confirmDelete', project.name), t('common.remove')))) return;
    await ui.attempt(async () => {
      await api.mirrorDelete(project.id);
      app.mirrors = await api.mirrorList();
    });
  }
</script>

<div class="page">
  <header>
    <h1>{t('nav.websites')}</h1>
    <button class="primary" onclick={() => (editing = null)}>
      <Icon name="plus" />{t('mirror.new')}
    </button>
  </header>

  {#each app.mirrors as project (project.id)}
    {const progress = $derived(app.mirrorProgress.get(project.id))}
    {const active = $derived(progress?.state === 'running' || progress?.state === 'finishing')}
    <article class="card">
      <div class="top">
        <div class="text">
          <h2 class="truncate">{project.name}</h2>
          <p class="truncate hint selectable" title={project.startUrls.join('\n')}>
            {project.startUrls.join(', ')}
          </p>
        </div>
        {#if active}
          <button
            disabled={progress?.state === 'finishing'}
            onclick={() => ui.attempt(() => api.mirrorStop(project.id))}
          >
            {t('mirror.stop')}
          </button>
        {:else}
          <button
            class={{ primary: !project.lastRun }}
            onclick={() => ui.attempt(() => api.mirrorStart(project.id))}
          >
            {startLabel(project)}
          </button>
        {/if}
        {#if project.lastRun}
          <button onclick={() => ui.attempt(() => api.mirrorOpen(project.id, false))}>
            {t('mirror.open')}
          </button>
          <button onclick={() => ui.attempt(() => api.mirrorOpen(project.id, true))}>
            {t('mirror.openFolder')}
          </button>
        {/if}
        <button
          class="icon"
          title={t('mirror.edit')}
          aria-label="{t('mirror.edit')}: {project.name}"
          disabled={active}
          onclick={() => (editing = project)}
        >
          <Icon name="edit" />
        </button>
        <button
          class="icon"
          title={t('common.remove')}
          aria-label="{t('common.remove')}: {project.name}"
          disabled={active}
          onclick={() => remove(project)}
        >
          <Icon name="close" />
        </button>
      </div>

      {#if active && progress}
        <Progress value={null} active label={project.name} />
        <p class="numeric hint">
          {t(`state.${progress.state}`)} · {t(
            'mirror.stats',
            progress.files,
            formatSize(progress.bytes, language()),
            progress.errors,
          )} · {t('mirror.queued', progress.queued)} · {formatSize(progress.speed, language())}/s
        </p>
        <ul class="hint">
          {#each progress.current as url (url)}<li class="truncate">{url}</li>{/each}
        </ul>
      {:else if progress?.state === 'failed'}
        <p class="error-text selectable">
          {progress.error
            ? `${errorText(progress.error.code)} ${progress.error.detail}`
            : t('state.failed')}
        </p>
      {:else if project.lastRun}
        {const run = $derived(project.lastRun)}
        <p class="numeric hint">
          {t('mirror.lastRun', formatTime(run.finishedAt, language()))} · {run.complete
            ? t('state.completed')
            : t('state.stopped')} · {t(
            'mirror.stats',
            run.files,
            formatSize(run.bytes, language()),
            run.errors,
          )}
        </p>
      {:else}
        <p class="hint">{t('mirror.neverRun')}</p>
      {/if}
    </article>
  {:else}
    <div class="placeholder">
      <Icon name="websites" size={32} />
      <h2>{t('mirror.empty')}</h2>
      <p>{t('mirror.emptyHint')}</p>
    </div>
  {/each}
</div>

{#if editing !== undefined}
  <MirrorEditor original={editing} onclose={() => (editing = undefined)} />
{/if}

<style>
  article {
    display: grid;
    gap: 8px;
  }
  .top {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .text {
    flex: 1;
    min-width: 0;
  }
  h2 {
    font-size: 13.5px;
  }
  ul {
    /* Reserves the space of all lines, so that the list does not jump. */
    min-height: 90px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
</style>
