// Available even when console management is disabled. This page does not load
// console assets or request management APIs.
import { getLang, onLangChange } from './lib/i18n.js?v=1';
import { createConsoleDialogs } from './console-dialogs.js';
import { createSettingsActions, settingsText } from './settings-actions.js';
import { createAdvancedSettings, advancedText } from './advanced-settings.js';
import { createAgentSettings, agentText } from './agent-settings.js';

createSettingsActions(document.getElementById('settings-actions'), createConsoleDialogs());
const advancedSettings = createAdvancedSettings(document.getElementById('advanced-settings'));
const agentSettings = createAgentSettings(document.getElementById('agent-settings'));
function openSection(section) {
    for (const tab of document.querySelectorAll('.settings-tab')) {
        const active = tab.dataset.section === section;
        tab.classList.toggle('active', active);
        if (active) tab.setAttribute('aria-current', 'page'); else tab.removeAttribute('aria-current');
    }
    document.getElementById('section-general').hidden = section !== 'general';
    document.getElementById('section-agent').hidden = section !== 'agent';
    document.getElementById('section-advanced').hidden = section !== 'advanced';
    if (section === 'agent') agentSettings.load(); else agentSettings.leave();
    if (section === 'advanced') advancedSettings.load();
}
document.querySelectorAll('.settings-tab').forEach(button => button.addEventListener('click', () => openSection(button.dataset.section)));
// This page makes no management requests by itself, so the AI tab appears only
// when the AI button of the desktop asks for it.
window.__ivncOpenSettingsSection = section => {
    document.getElementById(`nav-${section}`).hidden = false;
    openSection(section);
};
function translate() {
    document.documentElement.lang = getLang() === 'zh' ? 'zh-CN' : 'en';
    document.title = settingsText('settings');
    document.getElementById('settings-title').textContent = settingsText('settings');
    document.getElementById('settings-hint').textContent = settingsText('minimalHint');
    document.getElementById('nav-general').textContent = advancedText('general');
    document.getElementById('nav-agent').textContent = agentText('tab');
    document.getElementById('nav-advanced').textContent = advancedText('advanced');
}
translate();
onLangChange(translate);
