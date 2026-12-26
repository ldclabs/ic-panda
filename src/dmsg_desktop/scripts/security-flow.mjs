import assert from 'node:assert/strict'
import { join } from 'node:path'

/** Focused Electron coverage, using the smoke runner's isolated profile and daemon fixture. */
export async function securityFlow({ app, main, shots, methods, requests, emit, hold, waitFor, calls, created, formMatrix }) {
  let security = methods['account/security']()
  let keys = methods['device/key']()
  let failPolicy = false, failKeys = false, failSecurity = false
  let sequence = 160
  const last = method => calls.filter(c => c.method === method).at(-1)
  const count = method => calls.filter(c => c.method === method).length
  const make = (type, detail) => created((++sequence).toString(16).padStart(2, '0').repeat(32), type, detail)
  methods['account/security'] = () => {
    if (failSecurity) throw { code: 'INVALID_INPUT', message: 'Fixture security read failure' }
    return structuredClone(security)
  }
  methods['device/key'] = () => {
    if (failKeys) throw { code: 'INVALID_INPUT', message: 'Fixture hardware read failure' }
    return structuredClone(keys)
  }
  methods['account/policy'] = p => {
    if (failPolicy) throw { code: 'INVALID_INPUT', message: 'Fixture policy failure' }
    return make('account', { change: 'policy', ...security.policy, ...p, previous: security.policy })
  }
  const fixtureKit = {
    kit_id: 'a1'.repeat(32),
    suite: 'dmsg-pq-kit-v1',
    rk_pub: 'b2'.repeat(32),
    digest: 'c3'.repeat(32),
    card_text: 'DMSG-PQK1-AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-1111-2222-3333-4444',
    qr: 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=='
  }
  methods['account/pq_recovery_policy'] = p => make('account', {
    change: 'pq_recovery_policy',
    takeover_enabled: p.takeover_enabled,
    delay_ms: p.days * 86400000,
    content_recovery: p.content_recovery,
    offline_kit_id: p.kit_id ?? null,
    pq_lock: p.pq_lock,
    takeover_authority_warning: p.takeover_enabled,
    pq_unlock_history_exposure_warning: !!security.pq?.pq_lock && !p.pq_lock
  })
  methods['recovery/generate_pq_kit'] = () => structuredClone(fixtureKit)
  methods['recovery/verify_pq_kit'] = p => {
    if (p.card_text !== fixtureKit.card_text || p.kit_id !== fixtureKit.kit_id || p.rk_pub !== fixtureKit.rk_pub) {
      throw { code: 'INVALID_INPUT', message: 'Card text does not match generated recovery kit' }
    }
    return { verified: true, kit_id: p.kit_id }
  }
  methods['account/upgrade_pq_root'] = () => {
    security.pq = { ...security.pq, root_suite: 'dmsg-root-v4', pq_root_strict: true, pq_since_generation: 3 }
    return { root_generation: 3, root_suite: 'dmsg-root-v4' }
  }
  methods['session/migrate_device_bound'] = () => {
    keys.bound_tier = keys.hardware_tier
    keys.binding_upgrade_available = false
    return { bound_tier: keys.bound_tier }
  }
  methods['recovery/dispute'] = () => make('account', { change: 'dispute_recovery', op_id: security.pending_recovery.op_id })
  methods['account/hardware_policy'] = p => make('hardware_policy', { purposes: p.purposes, previous: keys.policy, missing_devices: [] })
  methods['device/pair_inspect'] = p => {
    if (p.token === 'wrong-kind-handoff') return { kind: 'device_pair', route: 'handoff', device_id: '34'.repeat(32), expires_at: Date.now() - 1, can_enroll: true, approvers: ['56'.repeat(32)] }
    if (p.token !== 'fixture-key-request') throw { code: 'INTEGRITY_FAILED' }
    return { kind: 'approval_key', route: 'approve', device_id: '34'.repeat(32), key_id: '5a'.repeat(32) }
  }
  methods['device/key_approve'] = p => make('approval_key', { device_id: p.device, key_id: '5a'.repeat(32) })
  const refresh = async () => {
    const before = count('account/security')
    emit('approval/changed')
    await waitFor(() => count('account/security') > before)
  }
  const dismissRequest = async (group, state = 'rejected') => {
    for (const r of requests.values()) if (r.source === 'gui') r.state = state
    await refresh()
    await main.getByTestId(`security-pending-${group}`).waitFor({ state: 'detached' })
  }
  const closeEditor = async () => {
    await main.mouse.move(0, 0)
    if (await main.locator('[data-tooltip-content]').count()) {
      await main.keyboard.press('Escape')
      await main.locator('[data-tooltip-content]').waitFor({ state: 'detached' })
    }
    await main.keyboard.press('Escape')
    await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  }
  const submit = main.getByTestId('security-submit')
  await main.evaluate(() => location.hash = '/settings/security')
  await main.getByTestId('security-policy-edit').waitFor()
  await main.getByTestId('approval-keys').waitFor()
  assert.equal(await main.locator('input:visible, textarea:visible').count(), 0, 'overview has no open forms')
  assert.equal(await main.getByTestId('approval-keys-require').isDisabled(), true, 'register a local key before requiring it')

  // Keyboard entry, unchanged values, a toggle restored in another order and the server's bounds.
  await main.getByTestId('security-policy-edit').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('daily-executions').waitFor()
  assert.equal(await submit.isDisabled(), true)
  await main.screenshot({ path: join(shots, 'security-policy-unchanged.png'), animations: 'disabled' })
  await main.getByTestId('security-purpose-FileAttestation').click()
  assert.equal(await submit.isEnabled(), true)
  await main.getByTestId('security-purpose-FileAttestation').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('daily-executions').fill('020')
  assert.equal(await submit.isDisabled(), true)
  for (const value of ['', '-1', '1.5', '65', '999999999999999999']) {
    await main.getByTestId('daily-executions').fill(value)
    assert.equal(await main.getByTestId('daily-executions').getAttribute('aria-invalid'), 'true')
    assert.equal(await submit.isDisabled(), true)
  }
  await main.getByTestId('daily-executions').fill('0')
  assert.equal(await submit.isEnabled(), true)
  await main.getByTestId('daily-executions').fill('7')
  await main.getByTestId('security-purpose-FileAttestation').click()
  failPolicy = true
  await submit.click()
  await main.getByTestId('security-editor-error').waitFor()
  await refresh()
  assert.equal(await main.getByTestId('daily-executions').inputValue(), '7')
  assert.equal(await main.getByTestId('security-purpose-FileAttestation').getAttribute('aria-checked'), 'false')
  assert.equal(await main.getByTestId('security-editor-error').isVisible(), true, 'refresh does not erase a submission error')
  await main.screenshot({ path: join(shots, 'security-policy-retry.png'), animations: 'disabled' })
  security.policy.daily_executions = 22
  await refresh()
  assert.equal(await main.getByTestId('daily-executions').inputValue(), '7', 'changed server value cannot erase a dirty draft')
  failPolicy = false
  const release = hold('account/policy')
  const before = count('account/policy')
  await submit.click()
  await waitFor(() => count('account/policy') > before)
  assert.equal(await submit.isDisabled(), true)
  assert.equal(await main.getByTestId('daily-executions').isDisabled(), true)
  assert.equal(await main.getByTestId('security-purpose-Statement').isDisabled(), true)
  assert.equal(await main.getByTestId('security-editor').getByTestId('dialog-close').isDisabled(), true)
  assert.deepEqual(last('account/policy').params, { daily_executions: 7, allowed_purposes: ['Statement', 'AppAction'], source: 'gui' })
  await release()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-policy').waitFor()
  assert.equal(await main.getByTestId('security-policy-edit').isDisabled(), true)
  await main.getByTestId('security-pending-policy').getByRole('button').click()
  assert.equal(count('account/policy'), before + 1, 'viewing a receipt never resubmits')
  assert.equal((await main.getByTestId('security-policy-daily').innerText()).trim(), '22', 'request creation is not applied state')
  await main.screenshot({ path: join(shots, 'security-policy-pending.png'), animations: 'disabled' })
  await dismissRequest('policy')
  await main.getByTestId('security-policy-edit').click()
  await main.getByTestId('daily-executions').fill('8')
  security.policy.allowed_purposes = ['FileAttestation', 'Statement']
  await refresh()
  await waitFor(async () => await main.getByTestId('security-purpose-AppAction').getAttribute('aria-checked') === 'false')
  assert.equal(await main.getByTestId('daily-executions').inputValue(), '8', 'untouched fields rebase independently from a dirty field')
  await closeEditor()

  assert.equal(await main.getByTestId('pending-recovery').count(), 0)
  await main.getByTestId('security-recovery-link').click()
  await main.getByTestId('security-recovery-edit').waitFor()
  await main.getByTestId('security-pq').waitFor()

  // Post-quantum root upgrade transitions the root suite to strict v4.
  const upgrades = count('account/upgrade_pq_root')
  await main.getByTestId('pq-upgrade-root').click()
  await waitFor(() => count('account/upgrade_pq_root') === upgrades + 1)
  await main.getByTestId('pq-upgrade-root').waitFor({ state: 'detached' })

  // Cancellation opens an approval; creating or reopening it does not cancel the recovery.
  security.pending_recovery = { op_id: 'ee'.repeat(32), new_auth: 'rdmx6-jaaaa-aaaaa-aaadq-cai', execute_after: Date.now() + 259200000, expires_at: Date.now() + 864000000 }
  await refresh()
  await main.getByTestId('pending-recovery').waitFor()
  const cancellations = count('recovery/dispute')
  await main.getByTestId('recovery-cancel').focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('security-pending-cancel').waitFor()
  assert.equal(count('recovery/dispute'), cancellations + 1)
  assert.equal(await main.getByTestId('pending-recovery').isVisible(), true)
  assert.equal(await main.getByTestId('recovery-cancel').isDisabled(), true)
  await main.getByTestId('security-pending-cancel').getByRole('button').click()
  assert.equal(count('recovery/dispute'), cancellations + 1, 'reopening the cancellation approval never resubmits')
  security.pending_recovery = null
  await dismissRequest('cancel', 'done')
  await main.getByTestId('pending-recovery').waitFor({ state: 'detached' })
  await main.getByTestId('recovery-empty').waitFor()

  // Recovery change, reverting and cancellation all have distinct outcomes.
  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('recovery-days').locator('[data-value="4"]').click()
  assert.equal(await submit.isEnabled(), true)
  await main.getByTestId('recovery-days').locator('[data-value="3"]').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('recovery-days').locator('[data-value="4"]').click()
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-recovery').waitFor()
  assert.deepEqual(last('account/pq_recovery_policy').params, {
    takeover_enabled: true,
    days: 4,
    content_recovery: 'vetkd_classic',
    pq_lock: false,
    source: 'gui'
  })
  security.recovery_delay_ms = 4 * 86400000
  await dismissRequest('recovery', 'done')
  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await main.getByTestId('recovery-days').locator('[data-value="4"]').getAttribute('data-state'), 'on')
  assert.equal(await submit.isDisabled(), true, 'completed policy becomes the new unchanged baseline')
  await closeEditor()

  // Turning recovery off keeps a single review and hides irrelevant delay controls.
  await main.getByTestId('security-recovery-edit').click()
  await main.getByTestId('recovery-enabled').focus()
  await main.keyboard.press('Space')
  assert.equal(await main.getByTestId('recovery-enabled').getAttribute('aria-checked'), 'false')
  assert.equal(await main.getByTestId('recovery-days').count(), 0)
  assert.equal(await main.getByTestId('recovery-mode-classic').isDisabled(), true)
  await main.screenshot({ path: join(shots, 'security-recovery-off-review.png'), animations: 'disabled' })
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-recovery').waitFor()
  assert.deepEqual(last('account/pq_recovery_policy').params, {
    takeover_enabled: false,
    days: 4,
    content_recovery: 'none',
    pq_lock: false,
    source: 'gui'
  })
  security.recovery_enabled = false
  security.pq.content_recovery = 'none'
  await dismissRequest('recovery', 'done')
  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('recovery-enabled').click()
  assert.equal(await main.getByTestId('recovery-days').count(), 1)
  await closeEditor()

  // Offline PQ Recovery Kit disables submit until card generation and readback verification pass.
  await main.getByTestId('security-recovery-edit').click()
  await main.getByTestId('recovery-mode-kit').click()
  await main.getByTestId('pq-kit-generate').waitFor()
  assert.equal(await submit.isDisabled(), true, 'offline_pq_kit disables submit before generating card')
  await main.getByTestId('pq-kit-generate').click()
  await main.getByTestId('pq-kit-card').waitFor()
  assert.equal(await main.getByTestId('pq-kit-card').inputValue(), fixtureKit.card_text)
  assert.equal(await main.getByTestId('pq-kit-card').evaluate(el => el.readOnly && el.labels.length === 1), true)
  assert.equal(await submit.isDisabled(), true, 'offline_pq_kit disables submit before readback verification')
  assert.equal(await main.getByTestId('pq-kit-verify').isDisabled(), true)
  await main.getByTestId('pq-kit-verify-input').fill('DMSG-PQK1-WRONG')
  await main.getByTestId('pq-kit-verify').click()
  await main.getByTestId('pq-kit-error').waitFor()
  assert.equal(await main.getByTestId('pq-kit-verified').count(), 0)
  assert.equal(await submit.isDisabled(), true, 'failed card readback keeps submit disabled')
  await main.getByTestId('pq-kit-verify-input').fill(fixtureKit.card_text)
  await main.getByTestId('pq-kit-error').waitFor({ state: 'detached' })
  await main.getByTestId('pq-kit-verify').click()
  await main.getByTestId('pq-kit-verified').waitFor()
  assert.deepEqual(last('recovery/verify_pq_kit').params, {
    card_text: fixtureKit.card_text,
    kit_id: fixtureKit.kit_id,
    rk_pub: fixtureKit.rk_pub
  })
  assert.equal(await submit.isEnabled(), true, 'verified card enables submit')
  await main.getByTestId('pq-kit-verify-input').fill(`${fixtureKit.card_text}-X`)
  await main.getByTestId('pq-kit-verified').waitFor({ state: 'detached' })
  assert.equal(await submit.isDisabled(), true, 'editing verify input invalidates verification')
  await main.getByTestId('pq-kit-verify-input').fill(fixtureKit.card_text)
  await main.getByTestId('pq-kit-verify').click()
  await main.getByTestId('pq-kit-verified').waitFor()
  assert.equal(await submit.isEnabled(), true)
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-recovery').waitFor()
  assert.deepEqual(last('account/pq_recovery_policy').params, {
    takeover_enabled: false,
    days: 4,
    content_recovery: 'offline_pq_kit',
    kit_id: fixtureKit.kit_id,
    rk_pub: fixtureKit.rk_pub,
    pq_lock: false,
    source: 'gui'
  })
  const approvalWindow = app.windows().find(page => page !== main)
  if (approvalWindow) {
    await approvalWindow.getByTestId('approval-change').waitFor()
    await approvalWindow.waitForFunction(kitId => document.body.textContent?.includes(kitId), fixtureKit.kit_id)
    await approvalWindow.screenshot({ path: join(shots, 'approval-pq-recovery-kit.png'), animations: 'disabled' })
  }
  security.pq.content_recovery = 'offline_pq_kit'
  security.pq.offline_kit_id = fixtureKit.kit_id
  security.pq.offline_rk_pub = fixtureKit.rk_pub
  security.pq.offline_recovery_ready = true
  await dismissRequest('recovery', 'done')

  // Devices without PQ keys block pq_lock; enabling and unlocking an active lock warn explicitly.
  security.pq.all_vault_devices_pq = false
  security.pq.devices_without_pq = 1
  await refresh()
  await main.getByTestId('pq-devices-need-update').waitFor()
  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await main.getByTestId('recovery-pq-lock').isDisabled(), true)
  await closeEditor()
  security.pq.all_vault_devices_pq = true
  security.pq.devices_without_pq = 0
  await refresh()
  await main.getByTestId('pq-devices-need-update').waitFor({ state: 'detached' })

  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await submit.isDisabled(), true)
  assert.equal(await main.getByTestId('pq-unlock-warning').count(), 0)
  await main.getByTestId('recovery-pq-lock').click()
  assert.equal(await main.getByTestId('recovery-pq-lock').getAttribute('aria-checked'), 'true')
  assert.equal(await main.getByTestId('recovery-mode-classic').isDisabled(), true)
  assert.equal(await submit.isEnabled(), true)
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-recovery').waitFor()
  assert.deepEqual(last('account/pq_recovery_policy').params, {
    takeover_enabled: false,
    days: 4,
    content_recovery: 'offline_pq_kit',
    kit_id: fixtureKit.kit_id,
    rk_pub: fixtureKit.rk_pub,
    pq_lock: true,
    source: 'gui'
  })
  security.pq.pq_lock = true
  await dismissRequest('recovery', 'done')

  await main.getByTestId('security-recovery-edit').click()
  assert.equal(await main.getByTestId('recovery-pq-lock').getAttribute('aria-checked'), 'true')
  assert.equal(await main.getByTestId('pq-unlock-warning').count(), 0)
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('recovery-pq-lock').click()
  assert.equal(await main.getByTestId('recovery-pq-lock').getAttribute('aria-checked'), 'false')
  await main.getByTestId('pq-unlock-warning').waitFor()
  assert.equal(await submit.isEnabled(), true)
  await main.screenshot({ path: join(shots, 'security-pq-unlock-warning.png'), animations: 'disabled' })
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-recovery').waitFor()
  assert.deepEqual(last('account/pq_recovery_policy').params, {
    takeover_enabled: false,
    days: 4,
    content_recovery: 'offline_pq_kit',
    kit_id: fixtureKit.kit_id,
    rk_pub: fixtureKit.rk_pub,
    pq_lock: false,
    source: 'gui'
  })
  if (approvalWindow) {
    await approvalWindow.waitForFunction(() => document.body.innerText.includes('classical roots'))
    await approvalWindow.getByText('classical roots', { exact: false }).scrollIntoViewIfNeeded()
    await approvalWindow.screenshot({ path: join(shots, 'approval-pq-unlock.png'), animations: 'disabled' })
  }
  security.pq.pq_lock = false
  await dismissRequest('recovery', 'done')

  await main.evaluate(() => location.hash = '/settings/security')
  await main.getByTestId('security-policy-edit').waitFor()

  // Hardware policy has its own draft and compares a set, not checkbox order.
  keys.key = { here: true, biometry_only: false, key_id: '5a'.repeat(32) }
  keys.policy = ['account_control', 'device_control', 'principal_control', 'payment']
  await refresh()
  await waitFor(() => main.getByTestId('approval-keys-require').isEnabled())
  await main.getByTestId('approval-keys-require').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('security-hardware-payment').click()
  await main.getByTestId('security-hardware-payment').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('security-hardware-attestation').click()
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  await main.getByTestId('security-pending-hardware').waitFor()
  assert.deepEqual(last('account/hardware_policy').params, { purposes: [...keys.policy, 'attestation'], source: 'gui' })
  await dismissRequest('hardware')

  // An inputless key action is an explicit task; its biometric preference cannot leak into another task.
  await main.getByTestId('security-key-edit').click()
  await main.getByTestId('security-biometry').click()
  await closeEditor()
  await main.getByTestId('device-bound-toggle').click()
  assert.equal(await main.getByTestId('security-biometry').getAttribute('aria-checked'), 'false')
  await closeEditor()
  // Windows Hello can bind the workspace independently of hardware approval keys.
  Object.assign(keys, { available: false, device_binding_available: true, biometry: false })
  methods['session/device_bound'] = p => {
    keys.device_bound = p.enable
    return { device_bound: p.enable }
  }
  await refresh()
  await main.getByTestId('approval-keys-unavailable').waitFor()
  const binding = main.getByTestId('device-bound-toggle')
  await binding.focus()
  await main.keyboard.press('Enter')
  await submit.waitFor()
  assert.equal(await main.getByTestId('security-biometry').count(), 0)
  assert.equal(await submit.isEnabled(), true)
  if (await main.evaluate(() => window.dmsg.platform === 'win32')) {
    await formMatrix(app, main, shots, 'windows-hello-binding-dialog', '[data-testid="security-editor"]')
  }
  await submit.focus()
  await main.keyboard.press('Enter')
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  assert.deepEqual(last('session/device_bound').params, { enable: true, biometry_only: false })
  await waitFor(() => keys.device_bound)
  await binding.click()
  await waitFor(() => !keys.device_bound)
  // Hardware tier upgrade migrates an active binding without unbinding.
  Object.assign(keys, {
    available: true,
    device_binding_available: true,
    biometry: true,
    device_bound: true,
    hardware_tier: 'secure_enclave',
    bound_tier: 'keychain_fallback',
    binding_upgrade_available: true
  })
  await refresh()
  await main.getByTestId('approval-keys-unavailable').waitFor({ state: 'detached' })
  await main.getByTestId('device-bound-upgrade').waitFor()
  assert.equal((await main.getByTestId('device-bound-tier').innerText()).trim(), 'keychain_fallback')
  await main.getByTestId('device-bound-upgrade').scrollIntoViewIfNeeded()
  await main.screenshot({ path: join(shots, 'security-device-bound-upgrade.png'), animations: 'disabled' })
  const migrations = count('session/migrate_device_bound')
  await main.getByTestId('device-bound-upgrade-action').click()
  await waitFor(() => count('session/migrate_device_bound') === migrations + 1)
  await main.getByTestId('device-bound-upgrade').waitFor({ state: 'detached' })
  assert.equal((await main.getByTestId('device-bound-tier').innerText()).trim(), 'secure_enclave')
  assert.equal(keys.device_bound, true, 'hardware migration preserves active device binding')
  await binding.click()
  await waitFor(() => !keys.device_bound)
  keys.bound_tier = null
  await refresh()
  await main.getByTestId('security-key-transfer').getByRole('button').click()
  await main.getByTestId('security-key-approve').click()
  await main.getByTestId('device-pair-request').fill('wrong-kind-handoff')
  await main.getByTestId('device-pair-inspect').click()
  await main.getByTestId('device-pair-preview').waitFor()
  assert.equal(await main.getByTestId('device-pair-request').isVisible(), true)
  assert.equal(await main.getByTestId('device-pair-review').count(), 0)
  assert.equal(await main.getByTestId('device-pair-enroll').count(), 0)
  await main.getByTestId('device-pair-request').fill('fixture-key-request')
  await main.getByTestId('device-pair-inspect').click()
  await main.getByTestId('device-pair-preview').waitFor()
  assert.equal(await main.getByTestId('approve-shown').count(), 0)
  await main.getByTestId('device-pair-review').click()
  await main.getByTestId('device-authorization').waitFor({ state: 'detached' })
  assert.equal(last('device/key_approve').params.device, '34'.repeat(32))
  await main.getByTestId('security-approve-login').click()
  assert.equal(await submit.isDisabled(), true)
  await main.getByTestId('approve-request').fill('binding-token')
  await submit.click()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  assert.deepEqual(last('account/bind_approve').params, { token: 'binding-token', source: 'gui' })

  // A failed hardware read is visible and retryable, without hiding account settings.
  failKeys = true
  await refresh()
  await main.getByTestId('security-key-error').waitFor()
  assert.equal(await main.getByTestId('security-key-edit').isDisabled(), true)
  assert.equal(await main.getByTestId('security-policy-edit').isEnabled(), true)
  failKeys = false
  await main.getByTestId('security-key-error').getByRole('button').click()
  await main.getByTestId('security-key-error').waitFor({ state: 'detached' })

  // Screenshot matrix covers the overview and every editor at the minimum window size.
  const window = await app.browserWindow(main)
  const cases = [['zh', 'light', 1180, 760], ['zh', 'dark', 760, 540], ['fr', 'light', 760, 540], ['ar', 'dark', 760, 540]]
  for (const [locale, appearance, width, height] of cases) {
    await window.evaluate((window, [width, height]) => window.setContentSize(width, height), [width, height])
    await main.evaluate(async ({ locale, appearance }) => { await window.dmsg.setLocale(locale); await window.dmsg.setAppearance(appearance) }, { locale, appearance })
    await main.waitForSelector(`html[lang|="${locale}"]`)
    await main.waitForFunction(dark => matchMedia('(prefers-color-scheme: dark)').matches === dark, appearance === 'dark')
    await main.evaluate(() => location.hash = '/settings/security')
    await main.getByTestId('security').scrollIntoViewIfNeeded()
    await main.screenshot({ path: join(shots, `security-overview-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
    await main.getByTestId('security-recovery-link').scrollIntoViewIfNeeded()
    await main.screenshot({ path: join(shots, `security-recovery-entry-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
    for (const [name, button] of [['policy', 'security-policy-edit'], ['recovery', 'security-recovery-edit'], ['hardware', 'approval-keys-require'], ['login', 'security-approve-login'], ['key', 'security-key-edit'], ['bound', 'device-bound-toggle'], ['key-approve', 'security-key-approve'], ['key-request', 'security-key-request']]) {
      await main.evaluate(path => location.hash = path, name === 'recovery' ? '/settings/recovery' : '/settings/security')
      if (['key-approve', 'key-request'].includes(name) && !await main.getByTestId(button).isVisible()) await main.getByTestId('security-key-transfer').getByRole('button').click()
      await main.getByTestId(button).click()
      const dialog = main.getByTestId(name === 'key-approve' ? 'device-authorization' : 'security-editor')
      await dialog.waitFor()
      if (name === 'policy') await main.getByTestId('daily-executions').fill('65')
      if (name === 'key-approve') {
        await main.getByTestId('device-pair-request').fill('fixture-key-request')
        await main.getByTestId('device-pair-inspect').click()
        await main.getByTestId('device-pair-preview').waitFor()
      }
      if (name === 'login') {
        await main.getByTestId('approve-request').fill('fixture-request-'.repeat(100))
      }
      if (name === 'key-request') {
        await submit.click()
        await main.getByTestId('approval-key-token').waitFor()
        assert.equal(await main.getByTestId('approval-key-token').evaluate(el => el.readOnly && el.labels.length === 1), true)
      }
      assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `${name} fits ${locale}`)
      await main.keyboard.press('Tab')
      assert.ok(await dialog.evaluate(el => el.contains(document.activeElement)), 'focus stays within the dialog')
      await main.screenshot({ path: join(shots, `security-${name}-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
      if (name === 'recovery') {
        await main.getByTestId('recovery-enabled').click()
        await main.getByTestId('recovery-days').waitFor()
        assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `enabled recovery fits ${locale}`)
        await main.screenshot({ path: join(shots, `security-recovery-on-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
        await main.getByTestId('pq-kit-generate').click()
        await main.getByTestId('pq-kit-card').waitFor()
        await main.getByTestId('pq-kit-verify-input').fill(fixtureKit.card_text)
        await main.getByTestId('pq-kit-verify').click()
        await main.getByTestId('pq-kit-verified').waitFor()
        await main.getByTestId('pq-kit-verified').scrollIntoViewIfNeeded()
        assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `pq kit fits ${locale}`)
        await main.screenshot({ path: join(shots, `security-recovery-pq-kit-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
      }
      if (name === 'key-approve') { await dialog.getByTestId('dialog-close').click(); await dialog.waitFor({ state: 'detached' }) }
      else await closeEditor()
    }
    await main.evaluate(() => location.hash = '/settings/recovery')
    await main.getByTestId('security-pq').waitFor()
    await main.getByTestId('security-pq').scrollIntoViewIfNeeded()
    assert.ok(await main.getByTestId('security-pq').evaluate(el => el.scrollWidth <= el.clientWidth + 1), `pq section fits ${locale}`)
    await main.screenshot({ path: join(shots, `security-pq-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
    security.pending_recovery = { op_id: 'ef'.repeat(32), new_auth: 'a-long-login-identity-'.repeat(6), execute_after: Date.now() + 259200000, expires_at: Date.now() + 864000000 }
    await refresh()
    await main.getByTestId('pending-recovery').waitFor()
    await main.getByTestId('pending-recovery').scrollIntoViewIfNeeded()
    await main.getByTestId('recovery-cancel').focus()
    assert.ok(await main.getByTestId('pending-recovery').evaluate(el => el.scrollWidth <= el.clientWidth + 1), `pending recovery fits ${locale}`)
    await main.screenshot({ path: join(shots, `recovery-pending-${locale}-${appearance}-${width}.png`), animations: 'disabled' })
    security.pending_recovery = null
    await refresh()
    assert.ok(await main.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `overview fits ${locale}`)
  }

  await main.evaluate(() => location.hash = '/settings/security')
  await main.getByTestId('security-policy-edit').waitFor()

  // Empty and failed reads remain usable; no invented applied values.
  security.logins = []
  await refresh()
  await main.getByTestId('security').scrollIntoViewIfNeeded()
  assert.equal(await main.getByTestId('logins').locator('li').count(), 1)
  failSecurity = true
  await refresh()
  await waitFor(() => main.getByTestId('security-policy-edit').isDisabled())
  failSecurity = false
  await refresh()
  await waitFor(() => main.getByTestId('security-policy-edit').isEnabled())

  // Leaving during a request cannot open a late approval or resurrect the editor.
  await main.getByTestId('security-policy-edit').click()
  await main.getByTestId('daily-executions').fill('9')
  const finishLate = hold('account/policy')
  const windowsBefore = app.windows().length
  const approvalBefore = app.windows().find(page => page !== main)
  const approvalUrl = approvalBefore?.url()
  await submit.click()
  await main.evaluate(() => location.hash = '/channels')
  await main.getByTestId('channel-list').waitFor()
  await finishLate()
  await main.getByTestId('security-editor').waitFor({ state: 'detached' })
  assert.equal(app.windows().length, windowsBefore)
  assert.equal(approvalBefore?.url(), approvalUrl, 'a late response cannot navigate the existing approval window')
  console.log('Security: unchanged/invalid guards, combined approval, retry and refresh drafts, pending receipts, recovery, hardware, late replies, keyboard and recovery-state screenshots passed')
}
