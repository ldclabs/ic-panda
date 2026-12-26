import assert from 'node:assert/strict'
import { test } from 'node:test'
import {
  auditNativeControls,
  inspectSvelte,
  reviewCounts,
  sharedImplementation
} from '../scripts/audit-native-controls.ts'

test('views have no remaining browser-default controls or dialogs', () => {
  const { controls } = auditNativeControls()
  assert.deepEqual(
    reviewCounts(controls.filter((c) => !sharedImplementation(c))),
    {},
    'Use DESIGN.md shared controls; do not add view-level exceptions.\n' +
      controls
        .filter((c) => c.review)
        .map((c) => `${c.file}:${c.line} ${c.kind}`)
        .join('\n')
  )
  assert.equal(controls.filter(sharedImplementation).length, 1)
  const settings = [
    'views/Security.svelte',
    'views/Profile.svelte',
    'views/Onboarding.svelte',
    'views/Legacy.svelte'
  ]
  assert.equal(
    controls.filter((c) => settings.includes(c.file)).length,
    0,
    'settings fields compose shared controls'
  )
})

test('control inventory distinguishes actual markup from comments, themed text fields and unlabelled inputs', () => {
  const controls = inspectSvelte(
    `
    <script>const example = '<select><option>example</option></select>'</script>
    <!-- <input type="checkbox" /> -->
    <label>Name <input /></label><textarea aria-label="Note"></textarea><input type="number" aria-label="Count" />
    <input placeholder="unlabelled" /><textarea placeholder="bare"></textarea>
    <select><option>actual</option></select><input type="checkbox" />
    <input type={kind} aria-label="Dynamic" /><button onclick={() => window.confirm('sure')}>Go</button>
  `,
    'fixture.svelte'
  )
  assert.deepEqual(
    controls.filter((c) => c.review).map((c) => c.kind),
    ['unlabelled:input:text', 'unlabelled:textarea', 'select', 'input:checkbox', 'input:dynamic', 'dialog:confirm']
  )
  assert.equal(controls.filter((c) => !c.review).length, 3)
})

test('only a matching label names a control, including an ID supplied by Svelte', () => {
  const controls = inspectSvelte(`
    <label for="title">Title</label><input id="title">
    <label for={id}>Body</label><textarea {id}></textarea>
    <input id="other"><textarea id={other}></textarea>
    <input {...props}><input aria-label="">
    <Field label="Name" for="name"><input id="wrong"></Field>
  `, 'fixture.svelte')
  assert.deepEqual(controls.map(c => c.review), [false, false, true, true, true, true, true])
})
