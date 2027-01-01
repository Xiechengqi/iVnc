import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import createRimeModule from '../web/ivnc/node_modules/@zh-keyboard/pinyin/data/rime-api.js';

export const data = new URL('../web/ivnc/node_modules/@zh-keyboard/pinyin/data/', import.meta.url);
export const output = new URL('../web/ivnc/virtual-keyboard/rime-precompiled/', import.meta.url);
const source = new URL('../web/ivnc/virtual-keyboard/rime-source/', import.meta.url);
const read = name => readFileSync(new URL(name, source));
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');
const spelling = syllable => syllable.replace(/^([nl])ue$/, '$1ve');

function standardReadings() {
    const readings = new Map();
    for (const line of read('kTGHZ2013.txt').toString().trimEnd().split(/\r?\n/)) {
        const [, code, pinyin] = /^U\+([0-9A-F]+): (\S+)/.exec(line);
        const plain = pinyin.normalize('NFD').replaceAll('u\u0308', 'v').replace(/\p{M}/gu, '');
        readings.set(String.fromCodePoint(parseInt(code, 16)), new Set(plain.split(',').map(spelling)));
    }
    if (readings.size !== 8105) throw new Error('Expected 8105 characters in kTGHZ2013.txt');
    return readings;
}

function allowedCharacters(standard) {
    const allowed = new Set(standard.keys());
    // TextDecoder's "gb2312" also accepts GBK extensions. Decode only the
    // 6,763 assigned Han positions of GB2312 (rows 16–87, five holes in 55).
    const decoder = new TextDecoder('gb2312', { fatal: true });
    for (let row = 0xb0; row <= 0xf7; row++) {
        for (let col = 0xa1; col <= (row === 0xd7 ? 0xf9 : 0xfe); col++) {
            allowed.add(decoder.decode(Uint8Array.of(row, col)));
        }
    }
    return allowed;
}

function dictionary() {
    const standard = standardReadings();
    const allowed = allowedCharacters(standard);
    const entries = new Map();
    const singles = new Map();
    const androidWords = new Map();
    function add(word, pinyin, frequency) {
        const key = word + '\t' + pinyin;
        const highest = Math.max(frequency, entries.get(key) ?? 0);
        entries.set(key, highest);
        return highest;
    }

    const android = gunzipSync(read('rawdict_utf16_65105_freq.txt.gz'));
    if (sha256(android) !== '408700f28a56091fa07f3b849a0f134fbfc71e6b2ae9b3f52973a5b076f599ff') {
        throw new Error('Android rawdict SHA-256 mismatch');
    }
    for (const line of new TextDecoder('utf-16le').decode(android).trimEnd().split(/\r?\n/)) {
        const [word, freq, , ...syllables] = line.split(/\s+/);
        if (![...word].every(c => allowed.has(c))) continue;
        const pinyin = syllables.map(spelling).join(' ');
        const frequency = add(word, pinyin, Number(freq));
        if (!androidWords.has(pinyin)) androidWords.set(pinyin, new Map());
        androidWords.get(pinyin).set(word, frequency);
        if (syllables.length === 1) {
            if (!singles.has(word)) singles.set(word, { frequency: 0, readings: new Set() });
            const single = singles.get(word);
            single.frequency += Number(freq);
            single.readings.add(pinyin);
        }
    }
    for (const [char, readings] of standard) {
        if (singles.has(char)) continue;
        for (const pinyin of readings) add(char, pinyin, 0.1);
        singles.set(char, { frequency: 0, readings });
    }

    // Compare with the original order, including changes below first place.
    const overtakes = [];
    function addOwn(word, pinyin, frequency, threshold = 1000) {
        const group = androidWords.get(pinyin);
        const original = group?.get(word) ?? 0;
        for (const [other, freq] of group ?? []) {
            if (freq > threshold && original < freq && freq < frequency) {
                overtakes.push({ word, pinyin, other, freq });
            }
        }
        add(word, pinyin, frequency);
    }

    for (const line of read('corrections.tsv').toString().trimEnd().split(/\r?\n/)) {
        if (line.startsWith('#')) continue;
        const [word, pinyin, extra] = line.split('\t');
        const group = androidWords.get(pinyin);
        if (extra !== undefined || !group?.has(word)) throw new Error('Invalid corrections.tsv row: ' + line);
        const best = Math.max(...group.values());
        if (group.get(word) === best) throw new Error('Already first in Android: ' + line);
        addOwn(word, pinyin, best + 1);
    }

    const levels = [0, 30000, 5000, 600, 200];
    const [header, ...lines] = read('modern.tsv').toString().replace(/\r?\n$/, '').split(/\r?\n/);
    if (!header.startsWith('#') || !header.includes('iVnc')) throw new Error('Missing modern.tsv header');
    for (const [i, line] of lines.entries()) {
        const match = /^(\p{Script=Han}+)\t([a-z]+(?: [a-z]+)*)\t([1-4])$/u.exec(line);
        const where = 'modern.tsv:' + (i + 2);
        if (!match) throw new Error(where + ' invalid row: ' + line);
        const [, word, pinyin, level] = match;
        const chars = [...word], syllables = pinyin.split(' ').map(spelling);
        if (chars.length !== syllables.length) throw new Error(where + ' syllable count: ' + word);
        for (const [j, char] of chars.entries()) {
            const py = syllables[j];
            if (!standard.get(char)?.has(py) && !singles.get(char)?.readings.has(py)) {
                throw new Error(where + ' unknown reading ' + char + ' ' + py + ' in ' + word);
            }
        }
        let frequency = levels[level];
        // Break ties like 花过 / 画过 by the Android order for the first
        // syllable. A fraction below one keeps the levels separate.
        const first = androidWords.get(syllables[0]);
        if (chars.length === 2 && /[了过着的他她你我吗]$/.test(word) && first?.has(chars[0])) {
            frequency += first.get(chars[0]) / (1 + Math.max(...first.values()));
        }
        const threshold = /[过着的吗他她]$/.test(word) ? 300 : 1000;
        addOwn(word, syllables.join(' '), frequency, threshold);
    }

    // Rime applies a fixed factor of about 1e-8 per extra word on top of
    // normalized frequencies, favoring two rare pieces over three common
    // words. Cubing offsets this while preserving order within a syllable.
    const max = Math.max(...entries.values());
    const rows = ['---', 'name: luna_pinyin', 'version: "1.0"', 'sort: by_weight',
        'use_preset_vocabulary: false', '...'];
    for (const key of [...entries.keys()].sort()) {
        rows.push(key + '\t' + (entries.get(key) / max) ** 3 * 1e8);
    }
    return { yaml: rows.join('\n') + '\n', singles, overtakes };
}

export async function build() {
    const { yaml, singles, overtakes } = dictionary();
    const engine = await createRimeModule({ wasmBinary: readFileSync(new URL('rime-api.wasm', data)) });
    const fs = engine.FS;
    for (const dir of ['/rime', '/rime/build', '/rime_user']) fs.mkdir(dir);
    for (const name of ['default.yaml', 'luna_pinyin.schema.yaml']) fs.writeFile('/rime/' + name, read(name));
    fs.writeFile('/rime/luna_pinyin.dict.yaml', yaml);
    const result = engine.ccall('rime_wasm_precompile', 'number', [], []);
    if (result !== 0) throw new Error('rime_wasm_precompile failed: ' + result);
    const files = new Map();
    for (const name of ['default.yaml', 'luna_pinyin.schema.yaml', 'luna_pinyin.table.bin', 'luna_pinyin.prism.bin']) {
        files.set(name, Buffer.from(fs.readFile('/rime/build/' + name)));
    }
    return { files, singles, overtakes };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
    const { files } = await build();
    mkdirSync(output, { recursive: true });
    for (const [name, bytes] of files) {
        writeFileSync(new URL(name, output), bytes);
        console.log(name, bytes.length, 'bytes sha256=' + sha256(bytes));
    }
}
