<script lang="ts">
  import Switch from '../components/Switch.svelte'
  import Section from '../components/page/Section.svelte'
  import { toast } from '../components/toast.svelte'
  import { t } from '../i18n/index.svelte'
  import { readReceipts, setReadReceipts } from './channels/preferences'

  /** What other people learn from reading their messages; kept on this device. */
  let receipts = $state(readReceipts())
  function change(on: boolean) {
    setReadReceipts(on)
    receipts = readReceipts()
    if (receipts !== on) toast(() => t('localStorageUnavailable'))
  }
</script>

<Section title={t('channels')} description={t('settingsInstant')} icon="channels" testid="message-privacy">
  <Switch checked={receipts} onCheckedChange={change} label={t('sendReadReceipts')} testid="read-receipts">{t('sendReadReceipts')}</Switch>
</Section>
