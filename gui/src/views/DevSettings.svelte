<script lang="ts">
  import { ui, t } from '../lib/state.svelte';

  // `save` is the Settings view's: it merges the patch into its copy, PUTs it and reports errors.
  let { save }: { save: (patch?: Record<string, unknown>) => Promise<void> } = $props();

  const lines = (v: string) =>
    v
      .split('\n')
      .map((x) => x.trim())
      .filter(Boolean);
  // Local copies of the saved settings; changes are sent as a patch.
  const init: any = $state.snapshot(ui.settings) ?? {};
  let roots = $state((init.dev_roots ?? ['~']).join('\n'));
  let exclude = $state((init.dev_exclude ?? []).join('\n'));
  let depth = $state(init.dev_max_depth ?? 6);
  let hours = $state(init.dev_refresh_hours ?? 24);
</script>

<section class="glass card" data-testid="dev-settings">
  <h2>{t('dev.settings')}</h2>
  <label class="col">{t('dev.roots')}
    <textarea class="mono" rows="3" bind:value={roots} onchange={() => save({ dev_roots: lines(roots).length ? lines(roots) : ['~'] })}></textarea>
  </label>
  <label class="col">{t('dev.exclude')}
    <textarea class="mono" rows="3" bind:value={exclude} onchange={() => save({ dev_exclude: lines(exclude) })}></textarea>
  </label>
  <div class="nums">
    <label>{t('dev.depth')}<input type="number" min="1" max="12" bind:value={depth} onchange={() => save({ dev_max_depth: Number(depth) })} /></label>
    <label>{t('dev.refresh_hours')}<input type="number" min="0" max="8760" bind:value={hours} onchange={() => save({ dev_refresh_hours: Number(hours) })} /></label>
  </div>
  <p class="faint small">{t('dev.settings_note')}</p>
</section>

<style>
  .col {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 13px;
    margin: 8px 0;
  }
  textarea {
    width: 100%;
    font-size: 12px;
    resize: vertical;
  }
  .nums {
    display: grid;
    gap: 8px;
  }
  .nums label {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 13px;
  }
  .nums input {
    width: 110px;
    margin-left: auto;
  }
  .small {
    font-size: 12px;
  }
</style>
