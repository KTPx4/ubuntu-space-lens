<script lang="ts">
  import { post, enc, ready } from '../lib/api';
  import { bytes } from '../lib/format';
  import { t, toast, errText, ui, loadPlans, loadSummary, loadReclaim, loadApps } from '../lib/state.svelte';
  import Icon from './Icon.svelte';

  let { plan, onchange }: { plan: any; onchange?: (p: any) => void } = $props();
  let strong = $state(false);
  let busy = $state(false);

  const statusChip: Record<string, string> = { pending: 'warn', approved: 'accent', rejected: '', executing: 'accent', done: 'good', partial: 'warn', failed: 'bad' };

  async function act(kind: 'approve' | 'reject' | 'execute') {
    busy = true;
    try {
      const body = kind === 'approve' ? { strong_confirm: strong } : kind === 'execute' ? { dry_run: false } : {};
      const p = await post(`/v1/plans/${enc(plan.id)}/${kind}`, body);
      onchange?.(p);
      if (kind === 'execute') {
        const r = p.result;
        const msg = plan.kind === 'stop' ? (r?.steps ?? []).map((x: any) => x.message).join('; ') : t('plans.result', { measured: bytes(r?.freed_bytes_measured ?? 0), df: bytes(r?.freed_bytes_df ?? 0) });
        toast(msg, r?.ok ? 'ok' : 'err');
        await Promise.allSettled([loadSummary(), loadReclaim(), loadApps()]);
      }
      await loadPlans();
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }
  // Report button positions whenever the plan state changes (UI tests click them).
  $effect(() => {
    const st = plan.status;
    requestAnimationFrame(() => setTimeout(() => ready(`plan-${st}`).catch(() => {}), 450));
  });
  const isAi = $derived(String(plan.created_by ?? '').startsWith('mcp') || String(plan.created_by ?? '').startsWith('api'));
</script>

<article class="plan">
  <header>
    <div>
      <h3>{plan.title}</h3>
      <div class="meta">
        <span class="chip {statusChip[plan.status] ?? ''}">{t(`plans.status.${plan.status}` as any)}</span>
        <span class="chip {isAi ? 'accent' : ''}">{#if isAi}<Icon name="ai" size={12} />{/if}{t('plans.by', { who: plan.created_by })}</span>
        <span class="chip">{t('plans.risk', { risk: plan.risk })}</span>
        {#if plan.requires_root}<span class="chip"><Icon name="shield" size={12} />{t('plans.root')}</span>{/if}
        <span class="mono faint">{plan.id}</span>
      </div>
    </div>
    <div class="big">{t('plans.frees', { bytes: bytes(plan.est_bytes) })}</div>
  </header>

  <ol class="steps">
    {#each plan.steps as s (s.id)}
      <li class="panel">
        <div class="st"><b>{s.title}</b><span class="num muted">{bytes(s.est_bytes)}</span></div>
        {#if s.cascade?.length}<div class="warn-line">{t('plans.cascade', { list: s.cascade.join(', ') })}</div>{/if}
        {#if s.autoremove?.length}<div class="muted small">{t('plans.autoremove', { list: s.autoremove.join(', ') })}</div>{/if}
        {#each (s.paths ?? []).slice(0, 6) as p}
          <div class="mono faint">{bytes(p.bytes)} · {p.path.replace(ui.boot?.home ?? '\u0000', '~')} · {p.confidence}</div>
        {/each}
        {#each (s.notes ?? []).filter((n: string) => n) as n}<div class="faint small">{n}</div>{/each}
      </li>
    {/each}
  </ol>

  {#if plan.irreversible?.length}
    <div class="irr"><b>{t('plans.irreversible')}</b><ul>{#each plan.irreversible as i}<li>{i}</li>{/each}</ul></div>
  {/if}
  {#if plan.warnings?.length}
    <div class="irr warnbox"><b>{t('plans.warnings')}</b><ul>{#each plan.warnings as w}<li>{w}</li>{/each}</ul></div>
  {/if}

  {#if plan.result}
    <div class="result panel">
      {#if plan.kind !== 'stop'}<b>{t('plans.result', { measured: bytes(plan.result.freed_bytes_measured), df: bytes(plan.result.freed_bytes_df) })}</b>{/if}
      {#each plan.result.steps as r}
        <div class="small {r.ok ? '' : 'bad'}">{r.id}. {r.ok ? '✓' : '✗'} {r.message} · {bytes(r.freed_bytes)}</div>
      {/each}
    </div>
  {/if}

  <footer>
    {#if plan.status === 'pending'}
      {#if plan.strong_confirm_required}
        <label class="strong"><input type="checkbox" bind:checked={strong} /> {t('plans.strong', { n: plan.cascade_count })}</label>
      {/if}
      <button class="btn" disabled={busy} onclick={() => act('reject')}><Icon name="x" />{t('plans.reject')}</button>
      <button class="btn primary" data-testid="approve" disabled={busy || (plan.strong_confirm_required && !strong)} onclick={() => act('approve')}><Icon name="check" />{t('plans.approve')}</button>
    {:else if plan.status === 'approved'}
      <button class="btn" disabled={busy} onclick={() => act('reject')}><Icon name="x" />{t('plans.reject')}</button>
      <button class="btn danger" data-testid="execute" disabled={busy} onclick={() => act('execute')}><Icon name="sparkle" />{busy ? t('plans.status.executing') : t('plans.execute')}</button>
    {/if}
  </footer>
</article>

<style>
  .plan {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  header {
    display: flex;
    justify-content: space-between;
    gap: 12px;
    align-items: flex-start;
  }
  h3 {
    margin: 0 0 6px;
    font-size: 17px;
  }
  .meta {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
    align-items: center;
  }
  .big {
    font-size: 18px;
    font-weight: 750;
    white-space: nowrap;
  }
  .steps {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .steps li {
    padding: 10px 12px;
  }
  .st {
    display: flex;
    justify-content: space-between;
    gap: 8px;
  }
  .warn-line {
    color: var(--warning);
    font-size: 12.5px;
    margin-top: 4px;
  }
  .small {
    font-size: 12px;
    margin-top: 3px;
  }
  .irr {
    border-left: 3px solid var(--danger);
    padding: 4px 12px;
    font-size: 13px;
  }
  .irr ul {
    margin: 4px 0 0;
    padding-left: 18px;
  }
  .warnbox {
    border-color: var(--warning);
  }
  .result {
    padding: 10px 12px;
  }
  .bad {
    color: var(--danger);
  }
  footer {
    display: flex;
    gap: 8px;
    justify-content: flex-end;
    align-items: center;
    flex-wrap: wrap;
  }
  .strong {
    display: flex;
    gap: 8px;
    align-items: center;
    margin-right: auto;
    color: var(--warning);
    font-weight: 600;
  }
</style>
