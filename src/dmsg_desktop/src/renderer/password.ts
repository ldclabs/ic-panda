const characters = new Intl.Segmenter(undefined, { granularity: 'grapheme' })

/** Whether the core refuses this new password for a lock, a backup or a link: under 12 characters as a person counts them. */
export const passwordShort = (value: string) => [...characters.segment(value.normalize('NFC'))].length < 12
