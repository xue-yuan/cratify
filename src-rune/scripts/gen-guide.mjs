// Writes src-rune/assets/guide.{zh,en}.json from static/js/views/guide.js (the one source of the
// Guide's text): each language's content is evaluated with that language's labels.
// Run: node src-rune/scripts/gen-guide.mjs
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const src = readFileSync(join(root, 'static/js/views/guide.js'), 'utf8');
const start = src.indexOf('const q = ');
const end = src.indexOf('/** Paragraph text with **bold**');
const code = src.slice(start, end);

function translator(locale) {
  const table = JSON.parse(readFileSync(join(root, `static/locales/${locale}.json`), 'utf8'));
  return (key, params = {}) => {
    let s = table[key] ?? key;
    if (typeof s === "object") s = s.other ?? Object.values(s)[0];
    return s.replace(/\{(\w+)\}/g, (m, k) => (k in params ? String(params[k]) : m));
  };
}

const run = (locale) => new Function('_', `${code}\nreturn { zh: zhContent(), en: enContent() };`)(translator(locale));
mkdirSync(join(root, 'src-rune/assets'), { recursive: true });
writeFileSync(join(root, 'src-rune/assets/guide.zh.json'), JSON.stringify(run('zh-Hant').zh, null, 1));
writeFileSync(join(root, 'src-rune/assets/guide.en.json'), JSON.stringify(run('en').en, null, 1));
console.log('ok');
