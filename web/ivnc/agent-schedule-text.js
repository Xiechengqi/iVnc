import { getLang } from './lib/i18n.js?v=1';

export const pad = number => String(number).padStart(2, '0');
export const days = [1, 2, 3, 4, 5, 6, 7];
export const dayNames = () => getLang() === 'zh'
    ? ['周一', '周二', '周三', '周四', '周五', '周六', '周日']
    : ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
export const scheduleLabel = () => getLang() === 'zh' ? '定时任务' : 'Scheduled tasks';

export function ruleText(rule) {
    const zh = getLang() === 'zh';
    if (rule.kind === 'once') {
        const day = new Intl.DateTimeFormat(getLang(), { month: 'short', day: 'numeric', timeZone: 'UTC' });
        return day.format(new Date(rule.date)) + ' ' + rule.time + (zh ? '，仅一次' : ', once');
    }
    const weekdays = rule.weekdays || days;
    const week = weekdays.join('');
    const label = week === '1234567' ? (zh ? '每天' : 'Every day')
        : week === '12345' ? (zh ? '工作日' : 'Weekdays')
        : weekdays.map(i => dayNames()[i - 1]).join(zh ? '、' : ', ');
    if (rule.kind === 'hourly') {
        const n = rule.hours;
        const interval = zh ? `每 ${n} 小时` : n === 1 ? 'Every hour' : `Every ${n} hours`;
        const minute = rule.minute ? (zh ? '，第 ' : ' at minute ') + pad(rule.minute) + (zh ? ' 分' : '') : '';
        const window = rule.window?.map(h => pad(h) + ':00').join('–');
        if (weekdays.length < 7) return [label, window, interval + minute].filter(Boolean).join(' ');
        return interval + minute + (window ? ' · ' + window : '');
    }
    return label + ' ' + rule.time;
}

export function localDay(at, timeZone) {
    const parts = new Intl.DateTimeFormat('en-CA', { timeZone, year: 'numeric', month: '2-digit', day: '2-digit' })
        .formatToParts(at);
    const values = Object.fromEntries(parts.map(p => [p.type, p.value]));
    return `${values.year}-${values.month}-${values.day}`;
}

export function nextDay(day) {
    return new Date(Date.parse(day) + 86400000).toISOString().slice(0, 10);
}

export function dateText(at, timeZone) {
    const today = localDay(Date.now(), timeZone), day = localDay(at, timeZone);
    const tomorrow = nextDay(today);
    const zh = getLang() === 'zh';
    const date = day === today ? (zh ? '今天' : 'Today') : day === tomorrow ? (zh ? '明天' : 'Tomorrow')
        : new Intl.DateTimeFormat(getLang(), {
            timeZone, year: day.slice(0, 4) === today.slice(0, 4) ? undefined : 'numeric', month: 'short', day: 'numeric',
        }).format(at);
    const clock = new Intl.DateTimeFormat(getLang(), { timeZone, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' });
    return date + ' ' + clock.format(at);
}
