import { localized as tr } from './lib/i18n.js?v=1';
import { writeLocalClipboardText } from './clipboard.js';

// Lit bars, a slash and a question mark distinguish all five levels in monochrome.
const signal = {
    good: 'M4 17v2m5-7v7m5-12v12m5-17v17',
    fair: 'M4 17v2m5-7v7m5-12v12',
    poor: 'M4 17v2',
    offline: 'M3 3l18 18',
    unknown: 'M3 6a4 4 0 1 1 6 3L7 11m0 4v.1',
};

function metric(value, suffix = '', digits = 0) {
    if (value == null || !Number.isFinite(Number(value))) return 'NA';
    return Number(value).toFixed(digits) + suffix;
}

export function createToolbarStatus(parent) {
    const button = document.createElement('button');
    button.type = 'button';
    button.id = 'network-quality';
    button.innerHTML = `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="3" stroke-linecap="round" aria-hidden="true"><path opacity=".32" d="${signal.good}"/><path/></svg><span id="conn-indicator"></span><span class="toolbar-network-warning"></span>`;
    const [icon, count, warning] = button.children;
    const info = document.createElement('div');
    info.className = 'toolbar-info';
    info.hidden = true;
    info.innerHTML = `<strong></strong><dl></dl><div class="toolbar-reduced"></div>
        <div class="toolbar-ip"><span></span><bdi class="ipv4-display"></bdi>
            <button type="button" aria-live="polite"></button><a target="_blank" rel="noopener noreferrer"></a></div>
        <div class="toolbar-connections"><span></span><a href="/connect" target="_blank" rel="noopener noreferrer"></a></div>`;
    parent.append(button, info);
    const [heading, list, reduced, ipRow, connections] = info.children;
    const [ipLabel, address, copy, test] = ipRow.children;
    let level = 'unknown', metrics, sessions, ip = '', copyTimer;

    function resetCopy() {
        clearTimeout(copyTimer);
        copy.textContent = tr('复制', 'Copy');
    }
    copy.onclick = async () => {
        const value = ip;
        // WebKit's HTTP copy command needs a non-empty selection. Keep any
        // existing selection and never move focus into a temporary input.
        const selection = window.getSelection();
        const select = selection?.isCollapsed && !navigator.clipboard?.writeText;
        let result;
        try {
            if (select) selection.selectAllChildren(address);
            await writeLocalClipboardText(value);
            result = tr('已复制', 'Copied');
        } catch {
            result = tr('复制失败', 'Copy failed');
        } finally {
            if (select) selection.removeAllRanges();
        }
        if (value !== ip) return;
        copy.textContent = result;
        clearTimeout(copyTimer);
        copyTimer = setTimeout(resetCopy, 1800);
    };

    function render() {
        const label = {
            good: tr('网络：优', 'Network: Good'),
            fair: tr('网络：良', 'Network: Fair'),
            poor: tr('网络：差', 'Network: Poor'),
            offline: tr('已断开', 'Offline'),
            unknown: tr('网络：检测中', 'Network: Checking'),
        }[level];
        if (!button.classList.contains(level)) {
            button.className = `taskbar-pin taskbar-network-quality ${level}`;
            icon.lastElementChild.setAttribute('d', signal[level]);
        }
        const text = level === 'poor' || level === 'offline' ? label : '';
        const number = sessions > 1 ? String(sessions) : '';
        if (warning.textContent !== text) warning.textContent = text;
        if (count.textContent !== number) count.textContent = number;
        heading.textContent = label;
        const lines = [label];
        const rows = metrics ? [
            ['RTT', metric(metrics.rttMs, 'ms')],
            [tr('丢包', 'Loss'), metric(metrics.lossRatePct, '%', 1)],
            ['FPS', metric(metrics.fps)],
            [tr('码率', 'Bitrate'), metric(metrics.bitrateMbps, 'Mbps', 2)],
            [tr('抖动', 'Jitter'), metric(metrics.jitterMs, 'ms')],
            [tr('类型', 'Type'), metrics.connectionType || 'NA'],
        ] : [];
        if (Number.isFinite(metrics?.network?.delay_ms)) {
            rows.push([tr('画面延迟', 'Picture delay'), metric(metrics.network.delay_ms, 'ms')]);
        }
        if (list.childElementCount !== rows.length * 2) {
            list.replaceChildren();
            for (const _ of rows) list.append(document.createElement('dt'), document.createElement('dd'));
        }
        rows.forEach(([key, value], index) => {
            list.children[index * 2].textContent = key;
            list.children[index * 2 + 1].textContent = value;
            lines.push(`${key}: ${value}`);
        });
        reduced.textContent = metrics?.network?.reduced ? tr('网速较慢，已自动降低画质', 'Slow network: picture quality reduced') : '';
        if (reduced.textContent) lines.push(reduced.textContent);
        ipRow.hidden = !ip;
        if (ip) lines.push(`${ipLabel.textContent}: ${ip}`);
        connections.firstElementChild.textContent = `${tr('连接数', 'Connections')}: ${sessions ?? '—'}`;
        lines.push(connections.firstElementChild.textContent);
        button.title = lines.join('\n');
        button.setAttribute('aria-label', button.title);
    }

    return {
        button, info,
        translate() {
            info.setAttribute('aria-label', tr('网络状态', 'Network status'));
            ipLabel.textContent = tr('出口 IP', 'Public IP');
            resetCopy();
            test.textContent = tr('测试连通性', 'Test reachability');
            test.title = `${test.textContent} (ping.pe)`;
            connections.lastElementChild.textContent = tr('查看', 'View');
            render();
        },
        updateNetwork(quality, samples, total) {
            level = Object.hasOwn(signal, quality) ? quality : 'unknown';
            metrics = samples;
            sessions = total;
            render();
        },
        updateIPv4Display(value) {
            const next = typeof value === 'string' ? value.trim() : '';
            ip = next === '--' || next === 'null' ? '' : next;
            resetCopy();
            address.textContent = ip;
            if (ip) test.href = `https://ping.pe/${encodeURIComponent(ip)}`;
            else test.removeAttribute('href');
            render();
        },
        destroy() { clearTimeout(copyTimer); },
    };
}
