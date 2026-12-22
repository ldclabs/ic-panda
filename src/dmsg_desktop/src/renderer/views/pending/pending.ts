/** One row of `pending/list`: something that has not left this device, or waits for the person. */
export interface PendingRow {
  kind: 'mail' | 'mark' | 'channel' | 'contacts'
  id: string
  subject: string
  created_at?: number
  state: string
  error?: string | null
  retry_at?: number
  /** Only the person can go on. */
  attention: boolean
  channel?: string
  folder?: string
  remote_folder?: string
  count?: number
  can_edit?: boolean
  can_resume?: boolean
  can_pause?: boolean
  can_cancel?: boolean
  can_dismiss?: boolean
  can_settle?: boolean
}
