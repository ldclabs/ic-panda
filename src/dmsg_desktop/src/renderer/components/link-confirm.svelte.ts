import { webDestination } from '../../shared/links'
import { bridge, errorText } from '../rpc'
import { toast } from './toast.svelte'

/** The web address waiting for the person to confirm where it goes. */
export const leaving = $state<{ url: string; host: string } | { url: null; host: null }>({ url: null, host: null })

/** A `dmsg://` link only moves a view; a web address says where it goes first. */
export function followLink(url: string, _host?: string) {
  if (/^dmsg:/i.test(url)) {
    void bridge(() => window.dmsg.openLink(url)).catch((error) => toast(() => errorText(error)))
    return
  }
  const destination = webDestination(url)
  if (!destination) return
  leaving.url = destination.url
  leaving.host = destination.host
}
