<script lang="ts">
  import Icon from '../../components/Icon.svelte'
  import { t } from '../../i18n/index.svelte'
  import { ago, when } from '../../rpc'
  import type { NoticeItem } from '../../../shared/notifications'
  import { deadlineLabel, noticeDetail, noticeIcon, noticeTitle, type NoticeNames } from './notice'

  let { item, names }: { item: NoticeItem; names: NoticeNames } = $props()
  const detail = $derived(noticeDetail(item))
</script>

<Icon name={noticeIcon(item)} class="mt-0.5 shrink-0 text-muted" />
<span class="grid min-w-0 flex-1 gap-1">
  <span class="flex items-baseline gap-2">
    <span class="min-w-0 flex-1 text-body font-medium text-ink [overflow-wrap:anywhere]">{noticeTitle(item, names)}</span>
    <time class="shrink-0 text-callout text-muted" datetime={new Date(item.updated_at).toISOString()} title={when(item.updated_at)}>{ago(item.updated_at)}</time>
  </span>
  {#if detail}<span class="text-callout leading-normal text-muted [overflow-wrap:anywhere]">{detail}</span>{/if}
  {#if item.deadline}<span class="text-callout text-ink" data-testid="reminder-deadline">{t(deadlineLabel(item))} · {when(item.deadline)}</span>{/if}
  {#if item.snoozed_until}<span class="text-callout text-muted" data-testid="reminder-snoozed">{t('noticeLater')} · {when(item.snoozed_until)}</span>{/if}
</span>
