// Writes src-rune/assets/guide.{zh,en}.json from src-rune/assets/guide.mjs (the one source of the
// Guide's text): each language's content is written with that language's labels.
// Run: node src-rune/scripts/gen-guide.mjs
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { guide } from '../assets/guide.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');

function translator(locale) {
  const table = JSON.parse(readFileSync(join(root, `src-rune/assets/locales/${locale}.json`), 'utf8'));
  return (key, params = {}) => {
    let s = table[key] ?? key;
    if (typeof s === "object") s = s.other ?? Object.values(s)[0];
    return s.replace(/\{(\w+)\}/g, (m, k) => (k in params ? String(params[k]) : m));
  };
}

writeFileSync(join(root, 'src-rune/assets/guide.zh.json'), JSON.stringify(guide(translator('zh-Hant')).zh, null, 1));
writeFileSync(join(root, 'src-rune/assets/guide.en.json'), JSON.stringify(guide(translator('en')).en, null, 1));
console.log('ok');
