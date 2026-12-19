<script lang="ts">
  import { post, get, enc } from '../lib/api';
  import { bytes, ago } from '../lib/format';
  import { ui, t, toast, errText, loadPlans } from '../lib/state.svelte';
  import PlanView from '../components/PlanView.svelte';
  import Icon from '../components/Icon.svelte';

  let picked = $state<Record<string, boolean>>({});
  let target = $state('10G');
  let strategy = $state('safe');
  let busy = $state(false);
  let openId = $state<string | null>(null);
  let full = $state<any>(null);

  const items = $derived(ui.reclaim?.items ?? []);
  const pickedBytes = $derived(items.filter((i: any) => picked[i.id]).reduce((a: number, i: any) => a + i.bytes, 0));
  const plans = $derived(ui.plans ?? []);

  // Open the newest pending plan by default (e.g. one an AI assistant just created).
  $effect(() => {
    if (!openId && plans.length) {
      const p = plans.find((x: any) => x.status === 'pending' || x.status === 'approved') ?? plans[0];
      openId = p.id;
    }
  });
  $effect(() => {
    const id = openId;
    if (!id) return;
    get(`/v1/plans/${enc(id)}`).then((p) => (full = p)).catch(() => (full = null));
  });

  async function create(body: any) {
    busy = true;
    try {
      const p = await post('/v1/plans', body);
      await loadPlans();
      openId = p.id;
      full = p;
      picked = {};
    } catch (e) {
      toast(errText(e), 'err');
    } finally {
      busy = false;
    }
  }
  const home = $derived(ui.boot?.home ?? '\u0000');
</script>

<div class="cl">
  <div class="left">
    <section class="glass card">
      <h2>{t('cleanup.free_up')}</h2>
      <div class="form">
        <input type="text" bind:value={target} style="width:90px" aria-label="target" />
        <select bind:value={strategy}>
          {#each ['safe', 'balanced', 'aggressive'] as s}<option value={s}>{t(`cleanup.strategy.${s}` as any)}</option>{/each}
        </select>
        <button class="btn primary" disabled={busy} onclick={() => create({ kind: 'cleanup', target_bytes: target, strategy })}><Icon name="sparkle" />{t('cleanup.make_plan')}</button>
      </div>
    </section>

    <section class="glass card rec">
      <div class="rh">
        <h2>{t('cleanup.reclaimable')} <span class="muted">{ui.reclaim?.total_human ?? ''}</span></h2>
        <button class="btn small" disabled={busy || !pickedBytes} onclick={() => create({ kind: 'cleanup', reclaim_ids: Object.keys(picked).filter((k) => picked[k]) })}>
          {t('cleanup.create')} {pickedBytes ? `(${bytes(pickedBytes)})` : ''}
        </button>
      </div>
      <div class="list">
        {#each items as it (it.id)}
          <label class="item panel">
            <input type="checkbox" bind:checked={picked[it.id]} />
            <span class="ellipsis"><b>{it.title.replace(home, '~')}</b><br /><span class="faint small">{it.details}</span></span>
            <span class="num"><b>{bytes(it.bytes)}</b>{it.estimate ? '~' : ''}</span>
            <span class="chips"><span class="chip {it.risk === 'low' ? 'good' : it.risk === 'medium' ? 'warn' : 'bad'}">{it.risk}</span><span class="chip">{it.requires_root ? t('cleanup.root') : t('cleanup.user')}</span></span>
          </label>
        {/each}
      </div>
    </section>
  </div>

  <div class="right">
    <section class="glass card plist">
      <h2>{t('plans.title')}</h2>
      {#if !plans.length}<p class="muted">{t('plans.none')}</p>{/if}
      {#each plans as p (p.id)}
        <button class="row-btn prow {openId === p.id ? 'sel' : ''}" onclick={() => (openId = p.id)}>
          <span class="ellipsis"><b>{p.title}</b><br /><span class="faint small">{p.created_by} · {ago(p.created_at)} · {p.steps} steps</span></span>
          <span class="chip">{t(`plans.status.${p.status}` as any)}</span>
          <span class="num">{p.est_human}</span>
        </button>
      {/each}
    </section>
    {#if full}
      <section class="glass card">
        <PlanView plan={full} onchange={(p) => (full = p)} />
      </section>
    {/if}
  </div>
</div>

<style>
  .cl {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.1fr);
    gap: 14px;
    min-height: 100%;
  }
  .left,
  .right {
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .form {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .rh {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    gap: 8px;
  }
  .list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .item {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) 90px auto;
    gap: 10px;
    align-items: center;
    padding: 8px 10px;
    cursor: pointer;
  }
  .chips {
    display: flex;
    gap: 4px;
  }
  .small {
    font-size: 11.5px;
  }
  .prow {
    grid-template-columns: minmax(0, 1fr) auto 80px;
    gap: 10px;
    padding: 8px 12px;
  }
</style>
