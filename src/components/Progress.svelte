<!-- Thin progress bar; without a value it only shows that something happens. -->
<script lang="ts">
  interface Props {
    /** Between 0 and 1, or `null` if the end is unknown. */
    value: number | null;
    active?: boolean;
    failed?: boolean;
    label: string;
  }
  const { value, active = false, failed = false, label }: Props = $props();
  const percent = $derived(value === null ? undefined : Math.round(value * 100));
</script>

<div
  class="track"
  role="progressbar"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={percent}
>
  <div
    class={['bar', { active, failed, unknown: value === null && active }]}
    style:width={value === null ? (active ? '30%' : '0') : `${value * 100}%`}
  ></div>
</div>

<style>
  .track {
    height: 6px;
    overflow: hidden;
    border-radius: 3px;
    background: var(--line);
  }
  .bar {
    height: 100%;
    border-radius: 3px;
    background: var(--accent);
  }
  .active {
    background: var(--flow);
  }
  .failed {
    background: var(--danger);
  }
  .unknown {
    animation: move 1.4s ease-in-out infinite alternate;
  }
  @keyframes move {
    to {
      transform: translateX(233%);
    }
  }
</style>
