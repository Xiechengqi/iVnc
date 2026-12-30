export function sourceUrl(address) {
    if (typeof address !== 'string' || !/^https?:\/\/[^\\/\s?#]/i.test(address) || /[\s\\]/.test(address)) return;
    try {
        const url = new URL(address);
        if (['http:', 'https:'].includes(url.protocol) && !url.username && !url.password) return url;
    } catch { /* The title alone is enough. */ }
}

// Plain messages can only link visible URLs.
export function appendLinks(body, text) {
    let offset = 0;
    for (const match of text.matchAll(/\bhttps?:\/\/[^\s<>"'，。！？、（）【】]+/gi)) {
        let end = match.index + match[0].length;
        while ('.,!?;:）)]'.includes(text[end - 1])) end--;
        const address = text.slice(match.index, end);
        let url;
        try { url = new URL(address); } catch { continue; }
        const link = document.createElement('a');
        link.className = '';
        link.textContent = address;
        link.href = url.href;
        link.target = '_blank';
        link.rel = 'noopener noreferrer';
        body.append(text.slice(offset, match.index), link);
        offset = end;
    }
    body.append(text.slice(offset));
}

function cells(line) {
    if (!line.includes('|')) return;
    // Not a lookbehind: Safari before 16.4 would reject the whole module.
    const row = [];
    let escaped = false;
    for (const part of line.trim().split('|')) {
        if (escaped) row[row.length - 1] += '|' + part;
        else row.push(part);
        escaped = part.endsWith('\\');
    }
    if (row.length < 2) return;
    if (!row[0]) row.shift();
    if (row.at(-1) === '') row.pop();
    if (row.length) return row.map(cell => cell.trim().replaceAll('\\|', '|'));
}

// Odd parts are bold. Only consume a mark once its partner is found on the same line.
function inline(text) {
    if (!text.includes('**')) return [text];
    const parts = [];
    let start = 0, open = -1;
    for (const { 0: mark, index } of text.matchAll(/\*\*|[\r\n]/g)) {
        if (mark !== '**') open = -1;
        else if (open < 0 || index === open + 2) open = index;
        else {
            parts.push(text.slice(start, open), text.slice(open + 2, index));
            start = index + 2;
            open = -1;
        }
    }
    return parts.concat(text.slice(start));
}

// Only the server's placements can introduce a picture. Use private delimiters
// during formatting so links, brackets and Markdown in the text stay literal.
const group = /\0\d+\0(?:\s*\0\d+\0)*/g;
const numbers = sequence => sequence.match(/\d+/g).map(Number);

export function parseAnswer(text, placements = []) {
    text = text.replaceAll('\0', '�');
    if (placements.length) {
        const chunks = [];
        let start = 0;
        for (const [at, n] of placements) {
            if (!Number.isInteger(n) || !Number.isInteger(at) || at < start || at > text.length) continue;
            chunks.push(text.slice(start, at), '\0' + n + '\0');
            start = at;
        }
        text = chunks.join('') + text.slice(start);
    }
    const siblings = [];
    const lines = Array.from(text.matchAll(/([^\r\n]*)(\r\n?|\n|$)/g), ([raw, line, end]) => {
        const row = cells(line);
        const item = /^([ \t]*)([-*•] |\d+(?:[.)] |、 ?))(.+)$/.exec(line);
        const entry = { raw, line, end, row, item };
        // An indented list between two numbered items doesn't interrupt their sequence.
        if (item) {
            const depth = siblings.length && item[1].length > siblings[0].item[1].length ? 1 : 0;
            siblings.length = depth + 1;
            const previous = siblings[depth];
            entry.numbered = /^\d/.test(item[2]);
            if (entry.numbered && previous?.numbered) entry.paired = previous.paired = true;
            siblings[depth] = entry;
        } else siblings.length = 0;
        return entry;
    });
    const tableAt = i => lines[i].row && lines[i + 1]?.row?.length === lines[i].row.length
        && lines[i + 1].row.every(cell => cell.length >= 3 && /^:?-{2,}:?$/.test(cell));
    const blocks = [], plain = [];
    function flush() {
        if (plain.length) blocks.push({ parts: inline(plain.join('')) });
        plain.length = 0;
    }
    for (let i = 0; i < lines.length;) {
        const { raw, line, end, row, item, numbered, paired } = lines[i];
        if (tableAt(i)) {
            flush();
            const start = i, width = row.length;
            i += 2;
            while (lines[i]?.row && !tableAt(i)) i++;
            if (width > 20 || i - start - 1 > 500) {
                blocks.push({ parts: [lines.slice(start, i).map(l => l.raw).join('')] });
                continue;
            }
            const rows = [row.map(inline)];
            for (let j = start + 2; j < i; j++) {
                const data = lines[j].row;
                if (data.length > width) data.push(data.splice(width - 1).join(' '));
                while (data.length < width) data.push('');
                rows.push(data.map(inline));
            }
            blocks.push({ rows, end: lines[i - 1].end });
            continue;
        }
        if (item && (!numbered || paired)) {
            flush();
            blocks.push({ list: numbered ? 'ol' : 'ul', indent: item[1], marker: numbered ? item[2] : '- ', parts: inline(item[3]), end });
        } else if (/^#{1,3} /.test(line)) {
            flush();
            blocks.push({ heading: true, parts: inline(line.slice(line.indexOf(' ') + 1)), end });
        } else if (raw) plain.push(raw);
        i++;
    }
    flush();
    return blocks;
}

function serialize(blocks, separator) {
    return blocks.map(({ rows, indent = '', marker = '', parts, end = '' }) => {
        if (rows) return rows.map(row => row.map(cell => cell.join('').replace(/[\t\r\n]/g, ' ')).join(separator))
            .join(separator === '\t' ? '\n' : separator) + end;
        return indent + marker + parts.join('') + end;
    }).join('');
}

// Resolve numeric references exclusively from this task's server-supplied links.
const reference = /(?:\[([^\[\]\0\r\n]+)\])?\(link ([1-9]\d{0,3})\)/g;
export const answerCopy = (blocks, describe = () => '', links) => serialize(blocks, '\t')
    .replace(reference, (_, label, n) => [label, sourceUrl(links?.[n])?.href].filter(Boolean).join(' '))
    .replace(group, (sequence, at, text) => {
        const captions = numbers(sequence).map(describe).filter(Boolean).join('\n');
        if (!captions) return '';
        const before = text[at - 1], after = text[at + sequence.length];
        return (before && /\S/.test(before) ? '\n' : '') + captions + (after && /\S/.test(after) ? '\n' : '');
    });
export const answerLine = (blocks, separator = ', ') => serialize(blocks, separator).replace(reference, (_, label) => label || '').replace(group, '').replace(/[\r\n]+/g, ' ');

function child(parent, tag) {
    const element = document.createElement(tag);
    parent.append(element);
    return element;
}

function answerText(parent, text, links) {
    let offset = 0;
    for (const { 0: token, 1: label, 2: n, index } of text.matchAll(reference)) {
        appendLinks(parent, text.slice(offset, index));
        const url = sourceUrl(links?.[n]);
        if (url) {
            const a = child(parent, 'a');
            a.href = url.href;
            a.target = '_blank';
            a.rel = 'noopener noreferrer';
            if (label) a.append(label + ' ');
            child(a, 'bdi').textContent = '(' + url.hostname + ')';
        } else if (label) parent.append(label);
        offset = index + token.length;
    }
    appendLinks(parent, text.slice(offset));
}

function renderInline(parent, parts, pictures, links) {
    parts.forEach((text, i) => {
        const label = () => i % 2 ? child(parent, 'strong') : parent;
        let start = 0;
        for (const match of text.matchAll(group)) {
            if (match.index > start) answerText(label(), text.slice(start, match.index), links);
            pictures?.(parent, numbers(match[0]));
            start = match.index + match[0].length;
        }
        if (start < text.length) answerText(label(), text.slice(start), links);
    });
}

function renderTable(parent, rows, pictures, links) {
    const box = child(parent, 'div');
    box.className = 'chat-table';
    const table = child(box, 'table');
    const head = table.createTHead(), body = table.createTBody();
    rows.forEach((row, i) => {
        const tr = child(i ? body : head, 'tr');
        for (const parts of row) {
            const cell = child(tr, i ? 'td' : 'th');
            if (/^[+\-¥$€£]?\d[\d.,:%/ -]*$/.test(parts.join(''))) cell.className = 'chat-number';
            renderInline(cell, parts, pictures, links);
        }
    });
}

export function renderAnswer(parent, blocks, pictures, links) {
    const lists = [];
    for (const block of blocks) {
        const { list, indent, marker, parts, rows, heading, end } = block;
        if (list) {
            const depth = lists.length && indent.length > lists[0].indent ? 1 : 0;
            lists.length = depth + 1;
            if (lists[depth]?.type !== list) {
                const element = child(depth ? lists[0].element.lastElementChild : parent, list);
                element.setAttribute('role', 'list');
                lists[depth] = { type: list, indent: indent.length, element };
            }
            const li = child(lists[depth].element, 'li');
            if (list === 'ol') li.append(marker);
            renderInline(li, parts, pictures, links);
            continue;
        }
        lists.length = 0;
        if (rows) renderTable(parent, rows, pictures, links);
        else {
            renderInline(heading ? child(parent, 'strong') : parent, parts, pictures, links);
            if (end) parent.append(end);
        }
    }
}
