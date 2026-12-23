<script lang="ts">
  import { Popover } from 'bits-ui'
  import { onMount, untrack } from 'svelte'
  import Icon from '../components/Icon.svelte'
  import Notice from '../components/page/Notice.svelte'
  import ReminderRow from '../views/reminders/ReminderRow.svelte'
  import { localeDir } from '../../shared/locales'
  import { buttonClass, iconButtonClass } from '../components/ui'
  import { locale, t } from '../i18n/index.svelte'
  import { call, errorText, single } from '../rpc'
  import { noNames, noticeNames } from '../views/reminders/notice'
  import type { PendingRow } from '../views/pending/pending'
  import type { NoticeItem } from '../../shared/notifications'

  /** The bell in the title bar: unresolved actions for the active account. */
  let { status, count = 0, go }: { status: any; count?: number; go: (path: string) => void } = $props()

  let open = $state(false)
  let items = $state<NoticeItem[]>([])
  /** Unsent work only the person can move on; its actions are on the page. */
  let unsent = $state(0)
  let names = $state.raw(noNames())
  let loading = $state(false)
  let error = $state('')
  let busy = $state(false)
  let run = 0, alive = true
  const context = $derived(`${status?.session}:${status?.account}:${status?.state}`)
  $effect(() => { void context; untrack(() => { run++; open = false; items = []; unsent = 0; names = noNames(); error = ''; busy = false }) })

  const account = $derived<string>(status?.account ?? '')

  const load = single(async () => {
    const turn = ++run
    const selected = account
    if (!account) { items = []; unsent = 0; return }
    loading = true
    error = ''
    try {
      const unlocked = status?.state === 'unlocked'
      const [page, known, rows] = await Promise.all([
        call<{ items: NoticeItem[] }>('notifications/list', { account, cursor: null, limit: 20 }),
        unlocked ? noticeNames() : Promise.resolve(noNames()),
        unlocked && status.draft_checkpoints ? call<PendingRow[]>('pending/list', { session: status.session }) : Promise.resolve([])
      ])
      if (turn !== run || selected !== account) return
      items = page.items
      names = known
      unsent = rows.filter((row) => row.attention).length
    } catch (e) {
      if (turn === run) error = errorText(e)
    } finally {
      if (turn === run) loading = false
    }
  })

  $effect(() => {
    void account
    if (open) untrack(() => void load())
  })

  async function follow(item: NoticeItem) {
    const selected = context
    busy = true
    try {
      await window.dmsg.notificationOpen(item.account, item.id, item.version)
      if (alive && context === selected) open = false
    } catch (e) {
      if (alive && context === selected) { error = errorText(e); open = true }
    } finally { if (alive && context === selected) busy = false }
  }

  const rowClass = 'flex w-full min-w-0 items-start gap-2.5 rounded-lg px-2 py-2 text-start outline-none transition-colors duration-100 hover:bg-wash focus-visible:ring-3 focus-visible:ring-focus/35'

  onMount(() => {
    const off = window.dmsg.onEvent((event) => {
      if (open && event.type === 'notifications/changed') void load()
    })
    return () => { alive = false; run++; off() }
  })
</script>

<Popover.Root bind:open>
  <Popover.Trigger class={iconButtonClass('ghost', 'lg', 'relative shrink-0 [-webkit-app-region:no-drag]')} aria-label={`${t('noticeTitle')}${count ? ` (${count})` : ''}`} title={t('noticeTitle')} data-testid="reminders-open">
    <Icon name="bell" />
    {#if count > 0}<span class="absolute -end-1 -top-1 rounded-full bg-gem-pale px-1 text-caption leading-4 font-semibold text-gem" data-testid="reminders-count">{count > 99 ? '99+' : count}</span>{/if}
  </Popover.Trigger>
  <Popover.Portal>
    <Popover.Content dir={localeDir(locale())} align="end" sideOffset={6} class="z-50 grid max-h-[min(460px,80vh)] w-[min(360px,calc(100vw-24px))] grid-rows-[auto_1fr_auto] rounded-xl border border-line bg-surface shadow-pop outline-none" data-testid="reminders-popover">
      <div class="flex items-center justify-between gap-2 border-b border-line px-3 py-2.5">
        <span class="text-callout font-semibold text-ink">{t('noticeTitle')}</span>
        <button class={buttonClass('ghost', 'xs')} onclick={() => { open = false; go('/settings/notifications') }} data-testid="reminders-popover-settings">{t('noticeSettings')}</button>
      </div>
      <div class="min-h-24 overflow-y-auto p-1.5">
        {#if error}<Notice failure={error} tone="danger">{error}</Notice>{/if}
        <ul data-testid="reminders-popover-list">
          {#if unsent > 0}
            <li>
              <button class={rowClass} onclick={() => { open = false; go('/reminders') }} data-testid="reminders-unsent">
                <Icon name="sync" class="mt-0.5 shrink-0 text-muted" />
                <span class="min-w-0 flex-1 text-body font-medium text-ink">{t('pendingWork')}</span>
                <bdi dir="ltr" class="text-callout text-muted">{unsent}</bdi>
              </button>
            </li>
          {/if}
          {#each items as item (item.id)}
            <li>
              <button class={rowClass} disabled={busy} onclick={() => follow(item)} data-testid="reminder-row">
                <ReminderRow {item} {names} />
              </button>
            </li>
          {:else}
            {#if !unsent}<li class="px-3 py-6 text-center text-callout text-muted" role="status">{loading ? t('loading') : t('reminderEmptyActions')}</li>{/if}
          {/each}
        </ul>
      </div>
      <div class="border-t border-line p-1.5">
        <button class={buttonClass('ghost', 'sm', 'w-full')} onclick={() => { open = false; go('/reminders') }} data-testid="reminders-all">{t('more')}</button>
      </div>
    </Popover.Content>
  </Popover.Portal>
</Popover.Root>
