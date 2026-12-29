<!-- Shows the questions queued in `ui.dialogs`, one at a time. -->
<script lang="ts">
  import { formatTime } from '../lib/format';
  import { language, t } from '../lib/i18n/index.svelte';
  import type { ConflictPolicy } from '../lib/types';
  import { ui, type DialogRequest } from '../lib/ui.svelte';
  import Modal from './Modal.svelte';

  const request = $derived(ui.dialogs[0]);

  let text = $state('');
  let policy = $state<ConflictPolicy>('resume');

  // Fill the input when a new question appears.
  $effect(() => {
    if (request?.type === 'prompt') text = request.value;
  });

  const policies = [
    ['resume', 'conflict.resume'],
    ['overwriteIfDifferent', 'conflict.overwriteIfDifferent'],
    ['overwriteIfNewer', 'conflict.overwriteIfNewer'],
    ['overwrite', 'conflict.overwrite'],
    ['rename', 'conflict.rename'],
    ['skip', 'conflict.skip'],
  ] as const;

  /**
   * Answers a question and shows the next one. The order matters: `request`
   * already refers to the next question once the current one is removed.
   */
  function finish(answer: () => void) {
    answer();
    ui.dialogs.shift();
  }

  function trustTitle(prompt: Extract<DialogRequest, { type: 'trust' }>['prompt']) {
    if (prompt.previous) return t('trust.changedTitle');
    return prompt.kind === 'certificate' ? t('trust.certificateTitle') : t('trust.hostKeyTitle');
  }

  function trustText(prompt: Extract<DialogRequest, { type: 'trust' }>['prompt']) {
    if (prompt.previous) return t('trust.changedText');
    return prompt.kind === 'certificate' ? t('trust.certificateText') : t('trust.hostKeyText');
  }
</script>

{#key request}
  {#if request?.type === 'confirm'}
    <Modal
      title={request.action}
      onclose={() => finish(() => request.resolve(false))}
      onsubmit={() => finish(() => request.resolve(true))}
    >
      <p>{request.text}</p>
      {#snippet footer()}
        <button type="button" onclick={() => finish(() => request.resolve(false))}>
          {t('common.cancel')}
        </button>
        <button class="primary">{request.action}</button>
      {/snippet}
    </Modal>
  {:else if request?.type === 'prompt'}
    {const submit = $derived(() => {
      // Spaces can be part of a password.
      const value = request.secret ? text : text.trim();
      if (value) finish(() => request.resolve(value));
    })}
    <Modal
      title={request.title}
      width={400}
      onclose={() => finish(() => request.resolve(null))}
      onsubmit={submit}
    >
      <label class="field">
        <span>{request.label}</span>
        <input
          type={request.secret ? 'password' : 'text'}
          bind:value={text}
          autocomplete="off"
          spellcheck="false"
        />
      </label>
      {#if request.hint}<p class="hint">{request.hint}</p>{/if}
      {#snippet footer()}
        <button type="button" onclick={() => finish(() => request.resolve(null))}>
          {t('common.cancel')}
        </button>
        <button class="primary" disabled={!(request.secret ? text : text.trim())}>
          {t('common.ok')}
        </button>
      {/snippet}
    </Modal>
  {:else if request?.type === 'conflict'}
    <Modal
      title={t('conflict.title')}
      onclose={() => finish(() => request.resolve(null))}
      onsubmit={() => finish(() => request.resolve(policy))}
    >
      <p>{t('conflict.text', request.count)}</p>
      <div class="choices">
        {#each policies as [value, key] (value)}
          <label><input type="radio" name="policy" {value} bind:group={policy} /> {t(key)}</label>
        {/each}
      </div>
      {#snippet footer()}
        <button type="button" onclick={() => finish(() => request.resolve(null))}>
          {t('common.cancel')}
        </button>
        <button class="primary">{t('conflict.start')}</button>
      {/snippet}
    </Modal>
  {:else if request?.type === 'trust'}
    {const prompt = $derived(request.prompt)}
    <Modal
      title={trustTitle(prompt)}
      width={600}
      onclose={() => finish(() => request.resolve(false))}
    >
      <p class={{ 'error-text': prompt.previous !== null }}>{trustText(prompt)}</p>
      <dl class="selectable">
        <dt>{t('connect.host')}</dt>
        <dd>{prompt.endpoint.replace(/^\w+:/, '')}</dd>
        {#if prompt.kind === 'certificate'}
          <dt>{t('trust.subject')}</dt>
          <dd>{prompt.subject}</dd>
          <dt>{t('trust.issuer')}</dt>
          <dd>{prompt.issuer}</dd>
          <dt>{t('trust.validity')}</dt>
          <dd>
            {formatTime(prompt.validFrom, language())} – {formatTime(prompt.validUntil, language())}
          </dd>
        {:else}
          <dt>{t('trust.keyType')}</dt>
          <dd>{prompt.subject}</dd>
        {/if}
        <dt>{t('trust.fingerprint')}</dt>
        <dd class="mono">{prompt.fingerprint}</dd>
        {#if prompt.previous}
          <dt>{t('trust.previous')}</dt>
          <dd class="mono">{prompt.previous}</dd>
        {/if}
      </dl>
      {#if prompt.reason}<p class="hint">{prompt.reason}</p>{/if}
      {#snippet footer()}
        <!-- Cancelling is the safe choice and therefore the highlighted one. The
             buttons do not submit the form, so Enter cannot confirm by accident. -->
        <button type="button" onclick={() => finish(() => request.resolve(true))}>
          {t('trust.accept')}
        </button>
        <!-- svelte-ignore a11y_autofocus -->
        <button
          type="button"
          class="primary"
          autofocus
          onclick={() => finish(() => request.resolve(false))}
        >
          {t('common.cancel')}
        </button>
      {/snippet}
    </Modal>
  {/if}
{/key}

<style>
  .choices {
    display: grid;
    gap: 6px;
  }
  .choices label {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .choices input {
    width: auto;
    min-height: 0;
    margin: 0;
    accent-color: var(--accent);
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 14px;
    margin: 0;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .mono {
    font-family: var(--mono);
    font-size: 12px;
  }
</style>
