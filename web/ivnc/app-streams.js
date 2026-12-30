/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

// Toolbar stream tabs for desktop apps that do not draw into the main
// compositor: shared apps running in a worker and started remote apps
// (taskbar `apps`). Each app gets one same-origin embedded view
// (/app-view/{token}/?embed=1) laid over the main video. Hidden views stay
// connected so their audio keeps playing. Only the top-level desktop page
// owns stream tabs; embedded views never create them.
import { appText, onLangChange, remoteStateText, serverErrorText } from "./lib/i18n.js?v=1";
import { createMultiAppView, multiAppText } from './multi-app-view.js';
import { createWindowNotice, windowPreviewText } from './window-notice.js';

// Taskbar `status` at which a view can be opened.
const READY = { shared: 'running', remote: 'connected' };
const RETRY_MIN_MS = 1000;
const RETRY_MAX_MS = 30000;
const STARTED_SELECT_MS = 60000;
const PREVIEW_RELEASE_MS = 15000;

// For the console page, which runs in an iframe of the desktop page: selects
// the app's stream tab once it appears after the user started it.
export function notifyAppStarted(id) {
	if (window.parent !== window) {
		window.parent.postMessage({ type: 'ivnc-app-started', id }, window.location.origin);
	}
}

const post = (stream, message) => stream.frame?.contentWindow?.postMessage({ ...message, view: stream.url }, window.location.origin);
const closeView = (url) => fetch(`${url}close`, { method: 'POST', keepalive: true }).catch(() => {});
const fromConsole = (source) => Array.from(document.querySelectorAll('iframe.web-console-frame'))
	.some((frame) => frame.contentWindow === source);

export function createAppStreams({ viewport, onChange, onEdgeHover, onWindowAction, onFrameReady = () => {}, onDisplayChange = () => {}, displayMode = () => 'fit', imeMode = () => null, onImePreference = () => {}, onImeError = () => {}, onTextInputState = () => {}, onScreenDoubleTap = () => {}, onCaptureTarget = () => {}, onDownload = () => {}, onAgentDismiss = () => {} }) {
	const streams = new Map();
	const recovery = window.__ivncRecovery;
	const activeStorageKey = `ivnc.app-stream.active.v1:${location.pathname}`;
	let order = [];
	let activeId = null;
	let annotations = null;
	let previews = [];
	let beforePreview = null;
	let virtualKeyboardActive = false;
	const placeholders = new Map();
	let pendingSelect = null;
	let restoreSelect = null;
	let linkedApp = new URLSearchParams(location.search).get('app');
	let disposed = false;
	try {
		const stored = JSON.parse(sessionStorage.getItem(activeStorageKey));
		if (stored && typeof stored.id === 'string') restoreSelect = { id: stored.id, until: Date.now() + STARTED_SELECT_MS };
	} catch (_) {}

	const layer = document.createElement('div');
	layer.className = 'app-streams';
	document.body.appendChild(layer);
	const multiApp = createMultiAppView({
		layer,
		onShow(members) {
			restoreSelect = null;
			if (!previews.length) beforePreview = activeId;
			activeId = null;
			pendingSelect = null;
			previews = members;
			leaveFrameFocus();
			updatePresentation();
			refresh();
		},
		onExit: () => activate(beforePreview),
		onSingle: activate,
		beforeEdit() {
			try { active()?.frame?.contentWindow?.dispatchEvent(new Event('ivnc-overlay-interaction')); } catch (_) {}
		},
	});

	// The parent work area already reserves its toolbar. Embedded views use
	// this entire box and must not subtract the toolbar a second time.
	function layout() {
		if (disposed) return;
		const own = viewport.getBoundingClientRect();
		const transform = viewport.style.transform;
		const shift = transform && transform !== 'none' ? new DOMMatrixReadOnly(transform).m42 : 0;
		const host = shift ? viewport.parentElement.getBoundingClientRect() : own;
		layer.style.transition = viewport.style.transition;
		layer.style.left = `${host.left}px`;
		layer.style.top = `${host.top + shift}px`;
		layer.style.width = `${host.width}px`;
		layer.style.height = `${host.height}px`;
		layer.classList.toggle('preview-narrow', host.width < 700);
		// A keyboard shift can move a frame without firing resize inside it.
		const marked = annotations && streams.get(annotations.id);
		if (marked?.frame) sendMarks(marked, annotations.marks);
	}
	window.addEventListener('resize', layout);
	const resizeObserver = new ResizeObserver(layout);
	resizeObserver.observe(viewport);
	layout();

	const ready = (s) => s.app.status === READY[s.app.kind];
	const windowState = s => ready(s) && !s.withdrawn && !recovery?.offline && s.state === 'connected'
		&& s.playback === 'playing' ? s.windowState : null;
	const canManage = s => onWindowAction && s.id === activeId && s.app.kind === 'shared' && s.app.can_rename !== false;
	const canPreview = s => s.app.kind === 'shared' || s.app.preview_supported === true;
	const slot = id => previews.findIndex(member => member.id === id);
	const inPreview = s => slot(s.id) >= 0 && canPreview(s);
	// A toolbar hover preview: visible and muted, never interactive.
	const peeking = s => s.peeking > 0 && (s.unlocked || canPreview(s));
	const wantsView = s => s.id === activeId || s.unlocked || ((inPreview(s) || peeking(s)) && !document.hidden);

	function tile(parent) {
		const wrap = document.createElement('div');
		wrap.className = 'app-stream';
		const status = document.createElement('div');
		status.className = 'app-stream-status';
		wrap.append(status);
		const button = document.createElement('button');
		button.className = 'app-preview-open';
		button.type = 'button';
		const caption = document.createElement('span');
		button.append(caption);
		wrap.append(button);
		button.hidden = true;
		parent.append(wrap);
		return { wrap, status, button, caption };
	}

	function entry(app) {
		const parts = tile(layer);
		parts.button.onclick = () => activate(app.id);
		parts.notice = createWindowNotice(parts.wrap, (action, button) => {
			const s = streams.get(app.id);
			if (s?.wrap === parts.wrap && windowState(s) && canManage(s)) onWindowAction(s.id, action, button);
		});
		// state: null (never opened) | 'connecting' | 'connected' | 'ended'
		// error: the server's answer when a view could not be opened.
		return { id: app.id, app, ...parts, frame: null, url: null, state: null, error: null, withdrawn: false, renewing: false,
			request: null, timer: null, releaseTimer: null, delay: 0, unlocked: false, ime: false, peeking: 0 };
	}

	// Mints a view token for this page and (re)loads the iframe with it.
	async function open(s) {
		clearTimeout(s.timer);
		s.timer = null;
		if (disposed || s.request || !ready(s) || !wantsView(s) || s.withdrawn) return;
		if (document.hidden || recovery?.offline) {
			s.state = 'ended';
			return;
		}
		const request = s.request = new AbortController();
		const timeout = setTimeout(() => request.abort(), 10000);
		s.renewing = s.state === 'ended';
		s.state = 'connecting';
		s.error = null;
		s.playback = s.windowState = null;
		refresh();
		try {
			const response = await fetch(`/api/apps/${encodeURIComponent(s.id)}/view`, { method: 'POST', signal: request.signal });
			const body = await response.json().catch(() => ({}));
			if (!response.ok || !body.url) throw Object.assign(new Error(body.error || response.statusText), { body, status: response.status });
			if (s.request !== request) {
				closeView(body.url);
				return;
			}
			if (!wantsView(s) || !ready(s)) {
				closeView(body.url);
				release(s);
				refresh();
				return;
			}
			if (s.url) closeView(s.url);
			s.url = body.url;
			if (s.frame) {
				s.frame.src = viewSource(s);
			} else {
				// src is set before insertion so no about:blank load is observed.
				s.frame = document.createElement('iframe');
				s.frame.title = s.app.name;
				s.frame.allow = "autoplay; clipboard-read; clipboard-write; fullscreen; microphone 'none'; camera 'none'";
				const frame = s.frame;
				frame.inert = s.id !== activeId;
				frame.tabIndex = s.id === activeId ? 0 : -1;
				frame.src = viewSource(s);
				frame.addEventListener('load', () => { if (s.frame === frame) loaded(s); });
				s.wrap.prepend(s.frame);
			}
		} catch (error) {
			if (s.request === request) {
				s.request = null;
				const refused = [401, 403, 429].includes(error.status) ||
					['remote_auth_failed', 'remote_access_revoked', 'remote_rate_limited'].includes(error.body?.code);
				end(s, refused ? 'refused' : 'error', error.body?.error ? error.body : null);
				if (!error.status && !recovery?.offline) recovery?.check();
			}
		} finally {
			clearTimeout(timeout);
			if (s.request === request) s.request = null;
		}
	}

	function viewSource(s) {
		return `${s.url}?embed=1${s.id !== activeId && (inPreview(s) || !s.unlocked) ? '&preview=1' : ''}`;
	}

	function loaded(s) {
		if (disposed || streams.get(s.id) !== s) return;
		// An expired token answers with an error document instead of the client.
		let client = false;
		try {
			const path = s.frame.contentWindow?.location.pathname;
			if (path !== s.url) return; // A load from the replaced document.
			client = !!s.frame.contentDocument?.getElementById('app');
		} catch (_) {}
		if (!client) {
			end(s, 'expired');
			return;
		}
		onFrameReady(s.frame.contentDocument);
		// Input normally forwards Tab to the remote application. Only leave
		// the picture for a currently visible, actionable notice.
		s.frame.contentWindow.addEventListener('keydown', event => {
			if (event.key !== 'Tab' || event.altKey || event.ctrlKey || event.metaKey
				|| event.isComposing || !event.target.matches?.('body, html, #overlayInput, .ivnc-text-input')) return;
			const notice = document.querySelector('.app-notice') || s.notice.box;
			const button = notice.querySelector(event.shiftKey ? 'button:last-child' : 'button');
			if (!button?.getClientRects().length || getComputedStyle(button).visibility !== 'visible') return;
			event.preventDefault();
			event.stopImmediatePropagation();
			s.frame.contentWindow.__ivncInput?.resetKeyboard();
			button.focus({ preventScroll: true });
		}, true);
		sync(s);
	}

	// Sends the view its current state. Runs on load and again on
	// ivnc-view-ready, since the view's listener may not exist at load yet.
	function sync(s) {
		syncPresentation(s, true);
		sendImeMode(s);
		post(s, { type: 'ivnc-virtual-keyboard-state', active: virtualKeyboardActive });
		// unlocked: the user has activated this tab, so audio may play.
		if (s.unlocked && !s.followed) post(s, { type: 'ivnc-unmute' });
		if (s.id === activeId && s.state !== 'ended' && !document.activeElement?.matches('.toolbar-open-app')) focusFrame(s, s.followed);
	}

	function syncPresentation(s, force = false) {
		if (!s.frame) return;
		const single = s.id === activeId;
		const preview = inPreview(s);
		const state = {
			type: 'ivnc-view-active',
			// A first frame can precede the input channel.
			active: single && s.state !== 'ended',
			visible: single || ((preview || peeking(s)) && ready(s) && !document.hidden && !s.withdrawn),
			preview: (!single && !s.unlocked) || preview,
			muted: previews.length > 0 || (single && !s.unlocked),
		};
		const key = JSON.stringify(state);
		if (!force && s.presentation === key) return;
		s.presentation = key;
		s.frame.inert = !single;
		s.frame.tabIndex = single ? 0 : -1;
		try {
			const view = s.frame.contentWindow;
			if (view.location.pathname === s.url) view.__ivncInput?.setViewActive(state.active);
		} catch (_) {}
		sendDisplayMode(s);
		post(s, state);
		if (annotations?.id === s.id) sendMarks(s, annotations.marks);
	}

    function focusFrame(s, following = false) {
        if (document.hidden || !document.hasFocus() || multiApp.isEditing() || document.querySelector('.toolbar-app-menu:not([hidden]), .launcher-popup[open]')
            || document.documentElement.hasAttribute('data-ivnc-modal-blocked')) return;
        const target = document.activeElement;
        if (following && target && !target.matches('body, html, #overlayInput, .ivnc-text-input, .app-streams iframe')) return;
        if (target?.closest?.('.web-terminal-modal:not(.minimized), .clipboard-assist, .download-panel, .download-notice, .pwd-overlay, .update-overlay, .toolbar-rename, .window-notice, .app-notice, .agent-capsule, .agent-sidebar')) return;
        s.frame?.contentWindow?.focus();
    }

	function leaveFrameFocus() {
		if (!document.activeElement?.closest?.('.app-streams iframe')) return;
		const hadFocus = !document.hidden && document.hasFocus();
		document.activeElement.blur();
		if (hadFocus) window.focus();
	}

    function sendImeMode(s, focus = false) {
        const enabled = imeMode();
        if (typeof enabled !== 'boolean') return; // Mobile keyboards need a tap.
        const controlling = s.id === activeId && s.state !== 'ended';
        if (focus && controlling) focusFrame(s);
        try {
            const view = s.frame?.contentWindow;
            if (view?.location.pathname === s.url) {
                view.__ivncInput?.setImeMode(enabled, false);
                if (controlling) view.__ivncInput?.restoreImeFocus();
            }
        } catch (_) {}
        post(s, { type: 'ivnc-ime-mode', enabled, view: s.url });
    }

	// Display changes must also reach background views, without activation,
	// audio or focus side effects. Load/ready repair messages sent too early.
	function sendDisplayMode(s) {
		post(s, { type: 'setDisplayMode', value: inPreview(s) ? 'fit' : displayMode() });
	}

	function end(s, reason, error = null) {
		if (disposed || streams.get(s.id) !== s) return;
		s.state = 'ended';
		s.renewing = false;
		s.error = error;
		s.playback = s.windowState = null;
		// Withdrawn access is not retried until the user clicks the tab or the app recovers.
		if (['revoked', 'replaced', 'administrator', 'refused'].includes(reason)) {
			s.withdrawn = true;
			clearTimeout(s.timer);
			s.timer = null;
		}
		if (!s.withdrawn && !s.timer && !s.request && ready(s) && wantsView(s) && !recovery?.offline && !document.hidden) {
			s.delay = Math.min(Math.max(s.delay * 2, RETRY_MIN_MS), RETRY_MAX_MS);
			s.timer = setTimeout(() => open(s), s.delay);
		}
		syncPresentation(s);
		refresh();
	}

	function release(s) {
		clearTimeout(s.timer);
		clearTimeout(s.releaseTimer);
		s.timer = s.releaseTimer = null;
		s.request?.abort();
		s.request = null;
		s.renewing = false;
		s.frame?.remove();
		if (s.url) closeView(s.url);
		s.frame = s.url = s.presentation = null;
		s.state = s.playback = s.windowState = s.error = null;
	}

	function remove(s) {
		release(s);
		streams.delete(s.id);
		s.wrap.remove();
		if (activeId === s.id) activate(null, { keepPending: true });
	}

	function describe(s) {
		const { kind, status } = s.app;
		const statusText = kind === 'remote' ? remoteStateText(status) : appText(status);
		if (s.state === 'ended' && s.withdrawn) return { dot: 'ended', text: serverErrorText(s.error) || appText('streamRevoked') };
		if (s.playback === 'offline' || ((s.state === 'ended' || s.renewing) && recovery?.offline)) return { dot: 'connecting', text: appText('streamOffline') };
		if (s.playback === 'reconnecting' || s.renewing) return { dot: 'connecting', text: appText('streamReconnecting') };
		if (!ready(s)) return { dot: status === 'starting' || status === 'connecting' ? 'connecting' : 'ended', text: statusText };
		if (s.state === 'connected') return { dot: 'connected', text: statusText };
		if (s.state === 'ended') return { dot: 'ended', text: serverErrorText(s.error) || appText('streamReconnecting') };
		if (s.state === 'connecting') return { dot: 'connecting', text: remoteStateText('connecting') };
		return { dot: 'connected', text: statusText };
	}

	function paint() {
		for (const s of streams.values()) {
			const index = slot(s.id);
			const fallback = index >= 0 && !canPreview(s);
			const normal = s.id === activeId;
			s.wrap.classList.toggle('active', normal);
			s.wrap.classList.toggle('peek', !normal && index < 0 && peeking(s));
			paintTile(s, index, s.app.name, ready(s) && !s.withdrawn);
			s.notice.paint(!fallback && (normal || index >= 0) ? windowState(s) : null, !normal, canManage(s));
			if (s.frame) s.frame.hidden = fallback || (!normal && index >= 0 && (!ready(s) || s.withdrawn));
			s.status.textContent = fallback && ready(s) ? multiAppText('unsupported') : describe(s).text;
			// The embedded client owns playback/codec error UI once loaded.
			s.status.classList.toggle('hidden', !fallback && (normal || (ready(s) && !s.withdrawn))
				&& (s.state === 'connected' || !!s.playback));
		}
		for (const [id, parts] of placeholders) {
			if (slot(id) >= 0 && !streams.has(id)) continue;
			parts.wrap.remove(); placeholders.delete(id);
		}
		previews.forEach((member, index) => {
			if (streams.has(member.id)) return;
			let parts = placeholders.get(member.id);
			if (!parts) {
				parts = tile(layer); placeholders.set(member.id, parts);
			}
			paintTile(parts, index, member.name || member.id, false);
			parts.status.textContent = multiAppText('unavailable');
		});
	}

	function paintTile(parts, index, name, available) {
		parts.wrap.classList.toggle('preview', index >= 0);
		parts.button.hidden = index < 0;
		if (index < 0) return;
		parts.wrap.dataset.slot = String(index);
		parts.wrap.style.setProperty('--preview-column', String(Math.max(1, index)));
		parts.caption.textContent = name;
		parts.button.disabled = !available;
		parts.button.setAttribute('aria-label', multiAppText('open', name));
	}

	function updatePresentation() {
		multiApp.setShowing(previews.length > 0);
		if (previews.length) {
			layer.dataset.previewCount = String(previews.length);
			layer.style.setProperty('--preview-columns', String(previews.length - 1));
		} else delete layer.dataset.previewCount;

		for (const s of streams.values()) {
			syncPresentation(s);
			if (wantsView(s)) {
				clearTimeout(s.releaseTimer);
				s.releaseTimer = null;
				if ((inPreview(s) || peeking(s)) && ready(s) && !document.hidden && !s.withdrawn && !s.timer
					&& (s.state === null || s.state === 'ended')) open(s);
			} else if (!s.releaseTimer && (s.url || s.request)) {
				s.releaseTimer = setTimeout(() => {
					s.releaseTimer = null;
					if (!wantsView(s) && !recovery?.offline) { release(s); refresh(); }
				}, PREVIEW_RELEASE_MS);
			}
		}
	}

	function refresh() {
		if (disposed) return;
		refreshCatalog();
		onChange();
	}

	function persistActive(id) {
		try {
			if (id) sessionStorage.setItem(activeStorageKey, JSON.stringify({ id }));
			else sessionStorage.removeItem(activeStorageKey);
		} catch (_) {}
	}

	function activate(id, { keepPending = false, restoring = false, explicit = false, following = false } = {}) {
		if (disposed) return;
		if (!restoring) restoreSelect = null;
		if (!keepPending && pendingSelect?.id !== id) pendingSelect = null;
		const next = (id && streams.get(id)) || null;
		if (!next && !activeId && !previews.length) return;
		previews = [];
		activeId = next ? next.id : null;
		if (next) {
			next.followed = following;
			if (!following) next.unlocked = true;
		}
		onCaptureTarget(explicit);
		updatePresentation();
		if (next) {
			sendDisplayMode(next);
			sendImeMode(next);
			if (next.state === null || next.state === 'ended') {
				next.withdrawn = false;
				next.delay = 0;
				open(next);
			}
			if (!following) post(next, { type: 'ivnc-unmute' });
			focusFrame(next, following);
		} else leaveFrameFocus();
		persistActive(activeId);
		refresh();
	}

	function restoreActive() {
		const intent = restoreSelect;
		if (!intent) return;
		if (Date.now() > intent.until) { restoreSelect = null; return; }
		const s = streams.get(intent.id);
		if (!s || !ready(s)) return;
		restoreSelect = null;
		activate(intent.id, { keepPending: true, restoring: true });
	}

	function selectPending() {
		const intent = pendingSelect;
		if (!intent || intent.phase === 'restarting') return;
		const following = !!intent.stillViewing;
		if (Date.now() > intent.until || (intent.wanted && !intent.wanted()) || (following && (document.hidden || !intent.stillViewing()))) {
			pendingSelect = null;
			return;
		}
		const s = streams.get(intent.id);
		if (!s) return;
		if (intent.phase !== 'reconnecting' || s.state === 'connected') pendingSelect = null;
		if (following && (s.app.kind !== 'shared' || s.withdrawn)) return;
		if (s.id !== activeId) activate(s.id, { keepPending: true, following });
	}

	// The start response and the taskbar announcement can arrive in either order.
	// Only an explicit, still wanted choice may leave the multi-app view.
	function selectStarted(id, wanted) {
		if (disposed || (previews.length && !wanted?.())) return;
		restoreSelect = null;
		if (streams.has(id)) activate(id);
		else pendingSelect = { id, wanted, until: Date.now() + STARTED_SELECT_MS };
	}

	function follow(id, stillViewing) {
		if (pendingSelect?.stillViewing) pendingSelect = null;
		if (!id || pendingSelect || previews.length || disposed) return;
		pendingSelect = { id, stillViewing, until: Date.now() + STARTED_SELECT_MS };
		selectPending();
	}

	function beginRestart(s) {
		const previousUrl = s.url;
		// Keep the user's selection across the empty taskbar snapshot between stop and start.
		const intent = activeId === s.id ? { id: s.id, phase: 'restarting' } : null;
		if (intent) { pendingSelect = intent; onCaptureTarget(false); }
		return restarted => {
			if (disposed) return;
			if (intent && pendingSelect === intent) {
				pendingSelect = restarted ? { id: s.id, phase: 'reconnecting', until: Date.now() + STARTED_SELECT_MS } : null;
			}
			if (!restarted) return;
			if (streams.get(s.id) === s && s.url === previousUrl && wantsView(s)) {
				// Some snapshots coalesce the stop/start. The old view token was still revoked.
				release(s);
				s.withdrawn = false;
				s.delay = 0;
				open(s);
			}
			selectPending();
		};
	}

	// Taskbar pushes alone never select a new app.
	function update(apps) {
		order = [];
		for (let app of apps) {
			if (!app || typeof app.id !== 'string' || order.includes(app.id)) continue;
			order.push(app.id);
			let s = streams.get(app.id);
			if (!s) {
				s = entry(app);
				streams.set(app.id, s);
			}
			const wasReady = ready(s);
			// A delayed taskbar snapshot may carry an older alias, while its
			// runtime status is still useful. Preserve only the newer name.
			if ((s.app?.name_revision ?? -1) > (app.name_revision ?? -1)) {
				app = { ...app, name: s.app.name, name_revision: s.app.name_revision };
			}
			s.app = app;
			if (s.frame) s.frame.title = app.name;
			if (app.status === 'auth_required' && !s.withdrawn) {
				release(s);
				end(s, 'revoked');
			}
			if (!ready(s) && !s.unlocked && (s.url || s.request)) release(s);
			// The app came back (remote reachable again, worker restarted).
			if (!wasReady && ready(s) && wantsView(s) && (s.state === 'ended' || s.state === null)) {
				s.withdrawn = false;
				s.delay = 0;
				open(s);
			}
		}
		for (const s of Array.from(streams.values())) {
			if (!order.includes(s.id)) remove(s);
		}
		if (linkedApp) {
			const stream = streams.get(linkedApp);
			linkedApp = null;
			if (stream && ready(stream)) activate(stream.id);
		}
		selectPending();
		restoreActive();
		updatePresentation();
		refreshCatalog();
		onCaptureTarget(false);
	}

	function refreshCatalog() {
		multiApp.update(order.map(id => streams.get(id)).filter(Boolean).map(s => ({
			id: s.id, name: s.app.name, unread: s.app.unread, available: canPreview(s) && ready(s) && !s.withdrawn,
		})));
		paint();
	}

	function tabs() {
		return order.map((id) => streams.get(id)).filter(Boolean).map((s) => {
			const { dot, text } = describe(s);
			return {
				key: `app:${s.id}`, appId: s.id, dot, unread: s.app.unread,
				label: s.app.name || s.id, title: `${s.app.name} · ${text}`,
				iconVersion: s.app.kind === 'shared' ? s.app.icon_version : null, appName: s.app.name, nameRevision: s.app.name_revision, canRename: s.app.can_rename,
				canManage: s.app.can_rename !== false, kind: s.app.kind,
				running: s.app.status === 'running' || s.app.status === 'starting' || s.app.status === 'connected' || s.app.status === 'connecting',
				statusText: text,
				available: ready(s) && !s.withdrawn,
				active: s.id === activeId, activate: () => activate(s.id, { explicit: true }),
				beginRestart: () => beginRestart(s),
			};
		});
	}

	const receiveMessage = (event) => {
		if (event.origin !== window.location.origin) return;
		const message = event.data || {};
		if (message.type === 'ivnc-app-started') {
			if (typeof message.id !== 'string' || !fromConsole(event.source)) return;
			selectStarted(message.id);
			return;
		}
		const s = Array.from(streams.values()).find((v) => v.frame && v.frame.contentWindow === event.source);
		// Messages from a view this page already replaced are stale.
		if (!s || (message.view && message.view !== s.url)) return;
		switch (message.type) {
			case 'ivnc-view-window': {
				if (message.view !== s.url || s.state === 'ended') break;
				const state = ['waiting', 'missing', 'closed'].includes(message.state) ? message.state : null;
				if (s.windowState === state) break;
				s.windowState = state;
				const restore = s.id === activeId && s.notice.box.contains(document.activeElement);
				paint();
				if (restore && !s.windowState) focusFrame(s);
				break;
			}
			case 'ivnc-view-ready':
				sync(s);
				if (s.id === activeId) { onCaptureTarget(false); onChange(); }
				break;
			case 'ivnc-download':
				if (s.id === activeId && message.view === s.url && s.state !== 'ended') onDownload(message.data);
				break;
			case 'ivnc-agent-dismiss':
				if (message.view === s.url && Number.isSafeInteger(message.through)) onAgentDismiss(s.id, message.through);
				break;
			case 'ivnc-view-state':
				if (s.state === 'ended') break;
				s.playback = message.playback || null;
				if (!['connecting', 'waiting', 'offline', 'reconnecting'].includes(s.playback)) s.renewing = false;
				if (message.state === 'ended') {
					end(s, String(message.reason || 'closed'));
				} else if (message.state === 'connected') {
					s.state = 'connected';
					s.delay = 0;
					if (pendingSelect?.phase === 'reconnecting' && pendingSelect.id === s.id) pendingSelect = null;
					refresh();
				} else if (message.state === 'connecting' && s.state !== 'ended') {
					s.state = 'connecting';
					syncPresentation(s);
					refresh();
				}
				break;
			case 'ivnc-reopen':
				if (s.withdrawn || message.view !== s.url) break;
				s.state = 'ended';
				open(s);
				refresh();
				break;
			case 'ivnc-ime-state':
				if (message.view !== s.url) break;
				s.ime = !!message.active;
				if (s.id === activeId) onChange();
				break;
            case 'ivnc-ime-preference':
                if (message.view === s.url && s.id === activeId && typeof message.enabled === 'boolean') onImePreference(message.enabled);
                break;
            case 'ivnc-ime-error':
                if (message.view === s.url && s.id === activeId && typeof message.reason === 'string') onImeError(message.reason);
                break;
            case 'ivnc-view-display':
                if (message.view === s.url && s.id === activeId) onDisplayChange();
                break;
            case 'ivnc-text-input-state':
                if (message.view === s.url && s.id === activeId) onTextInputState(message.state, s);
                break;
            case 'ivnc-screen-doubletap':
                if (message.view === s.url && s.id === activeId) onScreenDoubleTap();
                break;
			case 'ivnc-edge-hover':
				if (s.id === activeId) onEdgeHover();
				break;
		}
	};
	window.addEventListener('message', receiveMessage);
	function resumeViews() {
		if (document.hidden || recovery?.offline) return;
		for (const s of streams.values()) {
			if (s.state === 'ended' && !s.withdrawn) open(s);
		}
	}
	const unsubscribe = recovery?.onAvailability(up => {
		if (up) { resumeViews(); updatePresentation(); }
		else for (const s of streams.values()) {
			clearTimeout(s.timer);
			s.timer = null;
			if (s.request) {
				s.request.abort();
				s.request = null;
				s.state = 'ended';
			}
		}
		refresh();
	});
	const visibilityChanged = () => {
		if (document.hidden && pendingSelect?.stillViewing) pendingSelect = null;
		if (!document.hidden) resumeViews();
		updatePresentation();
	};
	document.addEventListener('visibilitychange', visibilityChanged);
	const untranslate = onLangChange(paint);

	// Each page closes only the view tokens it minted.
	const closePage = () => { for (const s of streams.values()) release(s); };
	window.addEventListener('pagehide', closePage);
	const resumePage = event => {
		if (!event.persisted) return;
		if (activeId) activate(activeId);
		else { updatePresentation(); refresh(); }
	};
	window.addEventListener('pageshow', resumePage);

	function agentVisible(s) {
		return !s.frame.hidden && (s.id === activeId || (inPreview(s) && ready(s) && !document.hidden && !s.withdrawn));
	}

	function sendMarks(s, marks) {
		const visible = agentVisible(s) ? marks.filter(mark => mark.expires > Date.now()) : [];
		post(s, { type: 'ivnc-agent-marks', marks: visible });
	}

	function agentMarks(id, marks) {
		annotations = marks.length ? { id, marks } : null;
		const s = streams.get(id);
		if (s?.frame) sendMarks(s, marks);
	}

	function agentCursor(id, message) {
		const s = streams.get(id);
		if (!s?.frame) return null;
		if (!message.hidden && !agentVisible(s)) return false;
		post(s, { type: 'ivnc-agent-cursor', ...message });
		return true;
	}

	const active = () => (activeId && streams.get(activeId)) || null;
	return {
		destroy() {
			disposed = true;
			unsubscribe?.();
			window.removeEventListener('resize', layout);
			window.removeEventListener('message', receiveMessage);
			window.removeEventListener('pagehide', closePage);
			window.removeEventListener('pageshow', resumePage);
			document.removeEventListener('visibilitychange', visibilityChanged);
			untranslate();
			resizeObserver.disconnect();
			closePage();
			multiApp.destroy();
			streams.clear(); activeId = null; layer.remove();
		},
		multiAppButton: multiApp.button,
		update,
		tabs,
		selectStarted,
		restoreId: () => restoreSelect?.id,
		activate: id => activate(id, { explicit: true }),
		follow,
		layout,
		syncDisplayMode() {
			if (!disposed) for (const s of streams.values()) sendDisplayMode(s);
		},
        syncImeMode(focus = false) {
            if (!disposed) for (const s of streams.values()) sendImeMode(s, focus);
        },
		activeId: () => activeId,
		// A hover preview alone never marks an application as read.
		visibleLocalApps: () => document.hidden ? [] : [...streams.values()].filter(s =>
			s.app.kind === 'shared' && ready(s) && !s.withdrawn && s.state !== 'ended'
			&& (s.id === activeId || inPreview(s))).map(s => s.id),
		focusActive() {
			const s = active();
			if (s && ready(s) && s.state !== 'ended' && !s.withdrawn) focusFrame(s);
		},
		agentCursor,
		agentMarks,
		// Keeps a muted, non-interactive view playing for a toolbar hover
		// preview. Unsupported single-view sources are never opened.
		peek(id) {
			const s = streams.get(id);
			if (disposed || !s || !ready(s) || s.withdrawn || !(s.unlocked || canPreview(s))) return null;
			s.peeking++;
			updatePresentation(); paint();
			let released = false;
			const current = () => !disposed && streams.get(id) === s;
			return {
				video() {
					try {
						if (!current() || !s.frame || s.frame.contentWindow?.location.pathname !== s.url) return null;
						const video = s.frame.contentDocument?.getElementById('stream');
						return video && video.readyState >= 2 && video.videoWidth > 0 ? video : null;
					} catch (_) { return null; }
				},
				status: () => current() ? describe(s).text : null,
				notice: () => current() && windowPreviewText(windowState(s)),
				release() {
					if (released) return;
					released = true;
					s.peeking = Math.max(0, s.peeking - 1);
					if (current()) { updatePresentation(); paint(); }
				},
			};
		},
		coversDesktop: () => !!activeId || previews.length > 0,
		isPreviewing: () => previews.length > 0,
		isActiveFrame: (frame) => !!activeId && streams.get(activeId)?.frame?.contentWindow === frame,
		frames: () => Array.from(streams.values()).map(s => s.frame).filter(Boolean),
        localDisplay() {
            const s = active();
            if (!s || disposed || previews.length || s.app.kind !== 'shared' || s.withdrawn
                || !ready(s) || s.state !== 'connected' || s.renewing) return null;
            try {
                const view = s.frame?.contentWindow;
                if (view?.location.pathname === s.url) return { id: s.id, view };
            } catch (_) {}
            return null;
        },
        webNavigationTarget() {
            const s = active();
            if (!s || disposed || previews.length || s.withdrawn || !ready(s) || s.state !== 'connected'
                || pendingSelect?.phase === 'restarting' || !s.url) return null;
            try {
                const frame = s.frame?.contentWindow;
                if (frame?.location.pathname === s.url && frame.__IVNC_WEB_NAVIGATION__ &&
                    frame.__ivncWebRTC?._send_channel?.readyState === 'open') return frame.__ivncInput;
            } catch (_) {}
            return null;
        },
		activeNetwork() {
			const s = active();
			if (!s || previews.length) return null;
			if (s.state === 'ended' || s.renewing) return { level: 'offline', recovery: s.withdrawn ? null : recovery?.offline ? 'offline' : 'reconnecting' };
			if (['offline', 'reconnecting'].includes(s.playback)) return { level: 'offline', recovery: s.playback };
			try {
				const view = s.frame?.contentWindow;
				return view?.location.pathname === s.url ? view.__ivncWebRTC?.networkQuality : null;
			} catch (_) { return null; }
		},
		activeInput() {
			try { return active()?.frame?.contentWindow?.__ivncInput || null; } catch (_) { return null; }
		},
		setVirtualKeyboardActive(active) {
			virtualKeyboardActive = !!active;
			for (const s of streams.values()) post(s, { type: 'ivnc-virtual-keyboard-state', active: virtualKeyboardActive });
		},
		// null when the main desktop has the keyboard.
		imeState: () => active()?.ime ?? null,
		toggleIme(desired) {
			const s = active();
			if (!s) return false;
			if (s.state === 'ended') return true;
			focusFrame(s);
			// Same-origin call preserves the toolbar tap's user activation on iOS.
			try {
				const input = s.frame?.contentWindow?.__ivncInput;
				if (input) { s.ime = input.toggleImeMode(desired); onChange(); return true; }
			} catch (_) {}
			// A loading view cannot accept keyboard input yet. Do not queue a
			// deferred focus which could steal focus from another application.
			return true;
		},
		downloadBase() {
			const s = active();
			if (!s || previews.length || s.state === 'ended' || s.withdrawn || !ready(s)) return null;
			try {
				const view = s.frame?.contentWindow;
				if (view?.location.pathname === s.url && view.__IVNC_DOWNLOAD__) return s.url;
			} catch (_) {}
			return null;
		},
		upload(files) {
			const s = active();
			if (!s) return false;
			post(s, { type: 'ivnc-upload', files });
			return true;
		},
		captureTarget() {
			const s = active();
			if (!s || disposed || previews.length || s.withdrawn || !ready(s)
				|| s.state === 'ended' || pendingSelect?.phase === 'restarting') return null;
			let rtc;
			try {
				const view = s.frame?.contentWindow;
				if (view && view.location.pathname === s.url) rtc = view.__ivncWebRTC;
			} catch (_) { return null; }
			return { key: s, name: s.app.name, remote: s.app.kind === 'remote', view: s.url,
				transport: rtc?._send_channel?.readyState === 'open' ? rtc.uplink : null };
		},
	};
}
