<script lang="ts">
  import { t, type MessageKey } from '$lib/i18n'
  import Glyph from './Glyph.svelte'
  import type { GlyphName } from './glyphs'

  const ROLES: {
    num: string
    id: string
    glyph: GlyphName
    title: MessageKey
    desc: MessageKey
  }[] = [
    {
      num: '01',
      id: 'collaboration',
      glyph: 'link',
      title: 'roleShareTitle',
      desc: 'roleShareDesc'
    },
    {
      num: '02',
      id: 'space',
      glyph: 'vault',
      title: 'roleVaultTitle',
      desc: 'roleVaultDesc'
    },
    {
      num: '03',
      id: 'mail',
      glyph: 'mail',
      title: 'roleMailTitle',
      desc: 'roleMailDesc'
    },
    {
      num: '04',
      id: 'agents',
      glyph: 'robot',
      title: 'roleAiTitle',
      desc: 'roleAiDesc'
    }
  ]
</script>

<div class="value-strip role-strip">
  {#each ROLES as item}
    <a href="#{item.id}">
      <span class="role-top">
        <span class="role-icon"><Glyph name={item.glyph} size={19} /></span>
        <b class="role-num" dir="ltr">{item.num}</b>
        <Glyph name="arrow-right" size={16} />
      </span>
      <span class="role-copy">
        <strong>{$t(item.title)}</strong>
        <small>{$t(item.desc)}</small>
      </span>
    </a>
  {/each}
</div>
