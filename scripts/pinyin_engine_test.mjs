// Run the same WebAssembly engine and incremental input calls as the keyboard, in Node.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { gzipSync } from 'node:zlib';
import { build, data, output } from './generate_rime_precompiled.mjs';

const core = readFileSync(new URL('../web/ivnc/virtual-keyboard/rime-core.js', import.meta.url));
const { createRimeRuntime } = await import('data:text/javascript;base64,' + core.toString('base64'));
const { files, singles, overtakes } = await build();

await test('only reviewed entries overtake frequent Android homophones', () => {
    const reviewed = [
        // modern.tsv (above 300 for 过、着、的、吗、他、她 and 1000 otherwise)
        '瑞幸>瑞星', '是的>使得', '是的>似的', '是的>实德', '在吗>在马',
        // corrections.tsv
        '按时>暗示', '猜猜>踩踩', '底部>地步', '反应>反映', '放假>房价', '搞笑>高校', '官网>观望',
        '几号>记号', '乐意>了一', '流向>刘翔', '旅行>履行', '全是>全市', '三十>三是', '说到>说道',
        '四十>四是', '所爱>索爱', '同意>统一', '要命>姚明', '粤语>越狱', '展示>战士', '只需>秩序',
    ];
    for (const { word, pinyin, other, freq } of overtakes) {
        console.log(pinyin, word, 'ahead of', other, freq.toFixed(1));
    }
    assert.deepEqual(overtakes.map(({ word, other }) => word + '>' + other).sort(), reviewed.sort());
});

await test('compiled data matches a clean build and fits the download budget', () => {
    assert.equal(files.size, 4);
    let raw = 0, gzip = 0;
    for (const [name, fresh] of files) {
        const bytes = readFileSync(new URL(name, output));
        assert(bytes.equals(fresh), name + ' differs, run npm run generate:rime-precompiled');
        raw += bytes.length;
        gzip += gzipSync(bytes).length;
    }
    console.log(files.size + ' files: ' + raw + ' bytes, ' + gzip + ' gzip');
    assert(gzip < 1_000_000);
});

// Node fetch doesn't read file: URLs. Serve only the local WASM and checked-in files.
async function loadRuntime() {
    const fetch = globalThis.fetch;
    globalThis.fetch = async url => {
        if (url === data.href + 'rime-api.wasm') {
            return new Response(readFileSync(new URL(url)), { headers: { 'Content-Type': 'application/wasm' } });
        }
        const prefix = data.href + 'precompiled/';
        assert(url.startsWith(prefix), url);
        const name = url.slice(prefix.length);
        assert(files.has(name), url);
        return new Response(readFileSync(new URL(name, output)));
    };
    try {
        return await createRimeRuntime({ wasmDir: data.href });
    } finally {
        globalThis.fetch = fetch;
    }
}

const engine = await loadRuntime();

async function type(pinyin) {
    await engine.clearInput();
    let state;
    for (let i = 1; i <= pinyin.length; i++) state = await engine.processFull(pinyin.slice(0, i));
    return state.candidates.map(c => c.text);
}

await test('word rankings and incremental input time', async () => {
    const words = readFileSync(new URL('pinyin_engine_words.tsv', import.meta.url), 'utf8')
        .split(/\r?\n/).filter(line => line && !line.startsWith('#'));
    let first = 0, topFive = 0, must = 0, keys = 0, elapsed = 0;
    const missing = [];
    for (const line of words) {
        const [input, word, group] = line.split('\t');
        const pinyin = input.replaceAll(' ', '');
        assert(/^[a-z]+$/.test(pinyin) && word && group, line);
        const start = performance.now();
        const candidates = await type(pinyin);
        elapsed += performance.now() - start;
        keys += pinyin.length;
        const index = candidates.indexOf(word);
        if (index === 0) first++;
        if (index >= 0 && index < 5) topFive++;
        if (group === 'must') {
            must++;
            if (index < 0) missing.push(word);
        }
        if (index !== 0) console.log(word, index < 0 ? 'missing' : '#' + (index + 1), 'first:', candidates[0]);
    }
    console.log('First ' + first + '/' + words.length + ', top five ' + topFive + '/' + words.length +
        ', must ' + (must - missing.length) + '/' + must + ', ' + keys + ' keys, ' + (elapsed / keys).toFixed(3) + ' ms/key');
    assert(must > 0);
    assert.deepEqual(missing, []);
    assert(first / words.length >= 0.95, 'expected at least 95% first');
    assert(topFive / words.length >= 0.98, 'expected at least 98% in the first five');
});

await test('common homophones stay first and modern alternatives stay in the first five', async () => {
    for (const [input, first, alternative] of [
        ['kuaile', '快乐', '快了'], ['bushu', '部署', '步数'], ['tizhi', '体制', '体脂'],
        ['daijia', '代价', '代驾'], ['gaode', '搞得', '高德'], ['jiaoche', '轿车', '叫车'],
        ['yidu', '一度', '已读'], ['loudong', '漏洞', '楼栋'], ['zhiji', '之际', '值机'],
        ['xibei', '西北', '西贝'], ['dajiang', '大奖', '大疆'], ['xianxing', '现行', '限行'],
        ['haoda', '好大', '好哒'], ['changan', '长安', '长按'], ['qujian', '区间', '取件'],
        ['haolei', '好累', '好嘞'], ['huabei', '华北', '花呗'], ['qingshi', '请示', '轻食'],
        ['weixin', '微信'], ['sixin', '私信'], ['weibo', '微博'], ['zaima', '在吗'],
        ['shide', '是的'], ['baoyou', '包邮'], ['daozhang', '到账'], ['dianshang', '电商'],
        ['dingding', '钉钉'], ['minsu', '民宿'], ['daodian', '到店'], ['ruixing', '瑞幸'],
        ['lvxing', '旅行'], ['muban', '模板'], ['dibu', '底部'], ['najia', '那家'],
        ['kule', '哭了'], ['jiaota', '叫他', '叫她'], ['hunle', '混了'], ['dengle', '等了'],
        ['shoule', '收了', '瘦了'], ['songle', '送了', '松了'], ['chale', '差了', '查了'],
        ['fanyingle', '反映了', '反应了'], ['yueguo', '越过', '约过'], ['jianta', '践踏', '见他'],
        ['shengde', '省得', '剩的'], ['tashangle', '踏上了', '他上了'],
        ['lijieguo', '理解过'], ['nonghaoma', '弄好吗'], ['fukuanma', '付款码', '付款吗'],
        ['tingchema', '停车码', '停车吗'], ['woshengbingle', '我生病了'], ['niheshuile', '你喝水了'],
    ]) {
        const candidates = await type(input);
        assert.equal(candidates[0], first, input);
        if (alternative) assert(candidates.slice(1, 5).includes(alternative), input + ' missing ' + alternative);
    }
    // 守着 stays first. Android ranks 收 ahead of 受 for the two level-4 alternatives.
    assert.deepEqual((await type('shouzhe')).slice(0, 3), ['守着', '收着', '受着']);
});

await test('abbreviations and spelling corrections preserve complete syllables', async () => {
    assert.equal((await type('yo'))[0], '哟');
    for (const [input, word] of [
        ['s', '是'], ['sh', '上'], ['nue', '虐'], ['xve', '学'],
        ['luen', '轮'], ['huei', '会'], ['jiou', '就'], ['yogn', '用'], ['hoa', '好'],
        ['jaio', '叫'], ['kaui', '快'], ['jain', '见'], ['jaing', '讲'], ['gaun', '关'], ['gaung', '光'],
        ['go', '够'], ['zho', '中'], ['zhon', '中'], ['zhog', '中'],
    ]) assert((await type(input)).includes(word), input + ' missing ' + word);
});

await test('common and rare characters and both spellings of 策略 can be selected', async () => {
    for (const [input, word] of [['jian', '见'], ['kun', '堃'], ['rong', '镕'], ['celve', '策略'], ['celue', '策略']]) {
        const candidates = await type(input);
        const index = candidates.indexOf(word);
        assert(index >= 0, input + ' missing ' + word);
        if (input === 'jian') assert(!candidates.slice(0, index).includes('开'));
        assert.equal((await engine.pick(index)).committed, word);
    }
});

await test('the 3,500 most frequent characters and all remaining singles have a reachable reading', async () => {
    // Rank by total Android single-character frequency across readings.
    const ranked = [...singles].sort((a, b) => b[1].frequency - a[1].frequency);
    const cache = new Map(), missing = [];
    assert(ranked.length >= 8105);
    for (const [i, [char, { readings }]] of ranked.entries()) {
        let found = false;
        for (const pinyin of readings) {
            if (!cache.has(pinyin)) cache.set(pinyin, new Set(await type(pinyin)));
            if (cache.get(pinyin).has(char)) { found = true; break; }
        }
        if (!found) missing.push(char);
        if (i === 3499) assert.deepEqual(missing, [], 'missing in the top 3500: ' + missing.join(''));
    }
    console.log('Reachable ' + (ranked.length - missing.length) + '/' + ranked.length + ' including the top 3500');
    assert.deepEqual(missing, []);
});

await engine.destroy();
