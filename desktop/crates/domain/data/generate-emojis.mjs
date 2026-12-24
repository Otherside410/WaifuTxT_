// Génère `emojis.tsv`, embarqué dans le client natif. À relancer à la main après une mise à jour de `emojibase-data` :
//   node desktop/crates/domain/data/generate-emojis.mjs
// Aucun accès réseau : lit le paquet npm déjà installé pour le client web (mêmes émojis, même ordre et mêmes codes que lui).
import { readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const load = (path) => require(`emojibase-data/${path}`)
const { version } = load('package.json')
const codes = load('en/shortcodes/emojibase.json')

/** Minuscules sans accent ; tout le reste sépare les mots. Doit rester d'accord avec `fold` de `src/emoji.rs`. */
const words = (text) =>
  text
    .toLowerCase()
    .replace(/œ/g, 'oe')
    .replace(/æ/g, 'ae')
    .normalize('NFD')
    .replace(/[̀-ͯ]/g, '')
    .split(/[^a-z0-9]+/)
    .filter(Boolean)

const seen = new Set()
const lines = []
for (const entry of [...load('fr/data.json')].sort((a, b) => (a.order ?? 99999) - (b.order ?? 99999))) {
  // Groupe 2 : morceaux d'émojis (teintes de peau, cheveux), inutilisables seuls.
  if (entry.group === undefined || entry.group === 2 || !codes[entry.hexcode]) continue
  // `+1` et `-1` gardent leur signe : le web les réduit tous deux à `1`, et perd ainsi 👎. Un code lisible passe devant.
  const shortcodes = [codes[entry.hexcode]]
    .flat()
    .map((code) => (/^[+-]\d$/.test(code) ? code : words(code).join('_')))
    .sort((a, b) => /^[+-]/.test(a) - /^[+-]/.test(b))
  if (seen.has(shortcodes[0])) continue
  seen.add(shortcodes[0])
  // `type` 1 : déjà en couleur sans sélecteur de variation. On l'ôte, pour envoyer la même clé que les réactions rapides (👍).
  const emoji = entry.type === 1 && [...entry.emoji].length === 2 ? entry.emoji.replace(/\ufe0f$/, '') : entry.emoji
  const label = entry.label.replace(/\s+/g, ' ')
  const known = new Set(words(label))
  const tags = [...new Set((entry.tags ?? []).flatMap(words))].filter((word) => !known.has(word))
  lines.push([entry.group, emoji, [...new Set(shortcodes)].join(' '), label, tags.join(' ')].join('\t'))
}
const header = `# emojibase-data ${version}, licence MIT (LICENSE-emojibase). Généré par generate-emojis.mjs : ne pas modifier.
# groupe\témoji\tcodes\tnom\tmots-clés
`
const output = new URL('emojis.tsv', import.meta.url)
writeFileSync(output, `${header}${lines.join('\n')}\n`)
console.log(`${lines.length} émojis, ${readFileSync(output).length} octets`)
