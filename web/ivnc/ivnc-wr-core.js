/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */
/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 *
 * This file incorporates work covered by the following copyright and
 * permission notice:
 *
 *   Copyright 2019 Google LLC
 *
 *   Licensed under the Apache License, Version 2.0 (the "License");
 *   you may not use this file except in compliance with the License.
 *   You may obtain a copy of the License at
 *
 *        http://www.apache.org/licenses/LICENSE-2.0
 *
 *   Unless required by applicable law or agreed to in writing, software
 *   distributed under the License is distributed on an "AS IS" BASIS,
 *   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 *   See the License for the specific language governing permissions and
 *   limitations under the License.
 */

import { WebRTCDemo } from "./lib/webrtc.js?v=28";
import { WebRTCDemoSignaling } from "./lib/signaling.js?v=1";
import { stringToBase64 } from "./lib/util.js?v=1";
import { Input } from "./lib/input2.js?v=23";
import { createStartupInput } from "./lib/startup-input.js";
import { usesTouchKeyboard } from "./lib/text-input.js";
import { Terminal } from "@xterm/xterm";
import { createTerminalSession } from "./terminal-session.js";
import { FitAddon } from "@xterm/addon-fit";
import terminalStyles from "@xterm/xterm/css/xterm.css?inline";
import { t, onLangChange, getLang } from "./lib/i18n.js?v=1";
import { createAppNotice } from "./app-notice.js";
import { createFitNotice } from "./display-notice.js";
import { createWindowNotice, watchWindows } from "./window-notice.js";
import { createDesktopLauncher } from "./desktop-launcher.js";
import { createAppStreams } from "./app-streams.js";
import { createToolbar } from "./toolbar.js";
import { windowPreviewSource, streamPreviewSource, staticPreviewSource } from "./hover-preview.js";
import { createGestureNavigation } from "./gesture-navigation.mjs";
import { createClipboard, writeLocalClipboardText } from "./clipboard.js";
import { createDownloads } from "./file-download.js";
import { createFileUploads } from "./file-upload.mjs";
import { createClipboardUI } from "./clipboard-ui.js";
import { createViewport, normalizeDisplayMode } from "./viewport.js";
import { createVirtualKeyboard } from "./virtual-keyboard/virtual-keyboard.js";
import { createToolbarVisibility } from "./toolbar-visibility.js";
import { createFloatingWindow } from "./floating-window.js";
import { installOverlayGuard, minimizeOtherOverlays, createConsoleShield, releaseOverlayInput } from "./overlay-manager.js";
import { computeOverlaySizes, computeTerminalOverlaySize } from "./overlay-layout.js";
import { createMediaCapture, mediaCaptureAvailable } from "./media-capture.js";
import { createAgentClient } from "./agent-client.js";
import { createAgentPanel, currentAgentTarget } from "./agent-panel.js";
import { createAgentCursorControl, createAgentCursorOverlay } from "./agent-overlay.js";

const MAIN_I18N = {
	zh: {
		videoConnecting: '正在连接画面…',
		videoWaiting: '已连接，正在等待画面…',
		videoBlocked: '浏览器暂停了画面，请点击播放。',
		videoNoData: '已连接，但尚未收到画面，请检查服务端或重新连接。',
		videoDecodeError: '画面解码失败，请重新连接；若持续出现，请检查视频编码兼容性。',
		videoPlaybackError: '画面播放失败，请点击重试。',
		videoConnectionError: '画面连接失败，请检查网络或重新连接。',
		videoUnsupported: '当前浏览器无法接收此视频格式或不支持画面连接。',
		videoPlay: '播放画面',
		videoRetry: '重试',
		// toolbar tooltips
		connectionsCount: n => `连接数: ${n}`,
		connectionMode: '连接模式',
		unpinTaskbar: '取消固定',
		pinTaskbar: '固定任务栏',
		imeOn: '中文输入 (Ctrl+Shift+Space)',
		imeOff: '关闭中文输入 (Ctrl+Shift+Space)',
		keyboardShow: '显示键盘',
		keyboardHide: '收起键盘',
		webBack: '网页后退', webForward: '网页前进', webReload: '刷新网页',
		captureDesktop: '主桌面', captureApp: '当前应用', captureNone: '请选择单个接收目标',
		captureStop: '停止共享', captureMic: '麦克风', captureVideo: '摄像头', captureRemote: '远程应用',
		captureFollow: '手动切换本机视图时共享会跟随',
		captureContext: '请通过受信任的 HTTPS 或 localhost 打开页面',
		captureBrowser: '当前浏览器未提供设备采集接口',
		captureReason: state => ({
			webOrigin: 'WebKitGTK 4.1 无法验证设备请求来自哪个网页，已停用媒体上行',
			cameraDesktop: '隔离模式下请先选择一个独立应用',
			cameraSource: '来源端没有可用的虚拟摄像头，请检查 v4l2loopback 和挂载权限',
			starting: '正在申请权限', switching: '正在切换', sending: '等待设备写入', on: '已写入', stopping: '正在释放',
			busy: '设备正被其他连接使用', device: '找不到可用设备', ended: '设备已断开', unavailable: '此连接不支持上行',
			timeout: '设备响应超时', connection: '连接已断开', sender: '发送失败', denied: '权限被拒绝',
			policy: '来源已禁用', plugin: '缺少解码组件', decode: '解码失败', write: '设备写入失败',
		})[state] || '共享失败，请重试',
		micOn: '关闭麦克风',
		micOff: '开启麦克风',
		cameraOn: '关闭摄像头',
		cameraOff: '开启摄像头',
		uploadFile: '上传文件到桌面',
		proxyTooltip: '代理',
		terminalTooltip: '终端',
		terminalConnecting: '正在连接…',
		terminalDisconnected: '已断开，正在重连，输入不会发送',
		terminalExpired: '会话已结束，已启动新的 shell',
		terminalExited: '终端已退出，正在启动新的 shell',
		terminalTruncated: '部分较早的终端输出未显示',
		terminalDisplaced: '此终端已在另一页面打开。点击或按任意键接回。',
		terminalFull: '8 个终端会话均在使用中。请先关闭一个空闲终端的标签页，再点击或按任意键重试。',
		terminalError: '无法启动终端。点击或按任意键重试。',
		consoleTooltip: '设置',
		// floating windows
		minimize: '最小化',
		terminalBackgroundTranslucent: '半透明',
		terminalBackgroundOpaque: '不透明',
		terminalTranslucentBackground: '半透明背景',
		terminalSwitchToOpaque: '切换为不透明背景',
		terminalSwitchToTranslucent: '切换为半透明背景',
		terminalPin: '置顶终端',
		terminalUnpin: '取消终端置顶',
		terminalPinned: '终端置顶',
		terminalRestore: '还原窗口位置和大小',
		terminalCopied: '已复制',
		terminalCopyManually: '已保留选区，请使用浏览器菜单中的“复制”',
		consoleTitle: '设置',
		proxyTitle: '代理',
		consoleFrameTitle: 'iVnc 设置',
		proxyFrameTitle: 'iVnc 代理',
		// connection management
		connectionMgmtTitle: '连接管理',
		clientFeatures: '客户端浏览器特征',
		clientFeatureBrowser: '浏览器',
		clientFeaturePlatform: '平台',
		clientFeatureLanguage: '语言',
		clientFeatureViewport: '视口',
		clientFeatureScreen: '屏幕',
		clientFeatureDpr: 'DPR',
		clientFeatureCpu: 'CPU 线程',
		clientFeatureMemory: '内存',
		clientFeatureTouch: '触控点',
		clientFeatureTimezone: '时区',
		clientFeatureNetwork: '网络',
		clientFeatureOnline: '在线',
		clientFeatureWebgl: 'WebGL',
		clientFeatureUnknown: '未知',
		networkPictureDelay: delay => `画面延迟: ${delay}`,
		networkReduced: '网速较慢，已自动降低画质',
		networkQualityGood: '网络：优',
		networkQualityFair: '网络：良',
		networkQualityPoor: '网络：差',
		networkQualityOffline: '离线',
		offline: '网络已断开，正在重新连接…',
		reconnecting: '正在重新连接…',
		restored: '连接已恢复。',
		accessEnded: '访问已结束。',
		administrator: '您已被管理员断开连接，请刷新页面重新连接。',
		networkQualityUnknown: '网络：检测中',
		networkQualityTooltip: (rtt, loss, fps, bitrate, jitter, type) => `RTT: ${rtt}\n丢包: ${loss}\nFPS: ${fps}\n码率: ${bitrate}\n抖动: ${jitter}\n类型: ${type}`,
		currentConnectionsCount: n => `当前连接数: ${n}`,
		connTime: '连接时间',
		connDuration: '持续',
		connType: '类型',
		noConnections: '暂无连接',
		durationHM: (h, m) => `${h}小时${m}分钟`,
		durationM: m => `${m}分钟`,
		// upload toast
		uploadFileTitle: '上传文件',
		uploadPaused: '连接已断开，恢复后将自动继续上传。',
		uploadCancel: '取消上传',
		uploadClose: '关闭',
		uploadSuccess: '✓ 上传成功',
		uploadSaved: '文件已保存到服务器的上传目录。',
		uploadUnconfirmed: '文件已发送，旧版服务器无法确认是否保存。',
		uploadReason: reason => ({
			disabled: '服务器已禁用文件上传。', too_large: '文件大小不能超过 512 MiB。',
			no_space: '服务器磁盘空间不足。上传超过 512 MiB 的文件后需至少剩余 1 GiB。',
			invalid_name: '文件名或路径无效，请重命名后重试。', invalid_request: '上传请求无效，请刷新页面后重试。',
			create_failed: '无法创建文件，请检查服务器上传目录及其写入权限。',
			write_failed: '服务器写入文件失败，请检查可用磁盘空间。', size_mismatch: '收到的文件大小与声明不符。',
			aborted: '上传已取消。', replaced: '另一个上传已替换此文件的上传。',
			stalled: '已 30 秒没有上传进展，请检查连接。', disconnected: '连接已断开，请重新连接后上传。',
			read_failed: '无法读取本地文件或文件夹。', send_failed: '无法发送文件，请重试。',
			legacy_empty: '旧版服务器无法接收空文件。',
		})[reason] || '上传失败，请重试。',
		uploadFailed: '✗ 上传失败',
	},
	en: {
		videoConnecting: 'Connecting video…',
		videoWaiting: 'Connected. Waiting for video…',
		videoBlocked: 'The browser paused video. Click to play.',
		videoNoData: 'Connected, but no video has arrived. Check the server or reconnect.',
		videoDecodeError: 'Video decoding failed. Reconnect, or check video codec compatibility if it persists.',
		videoPlaybackError: 'Video playback failed. Click to retry.',
		videoConnectionError: 'Video connection failed. Check the network or reconnect.',
		videoUnsupported: 'This browser cannot receive the video format or establish a video connection.',
		videoPlay: 'Play video',
		videoRetry: 'Retry',
		connectionsCount: n => `Connections: ${n}`,
		connectionMode: 'Connection mode',
		unpinTaskbar: 'Unpin taskbar',
		pinTaskbar: 'Pin taskbar',
		imeOn: 'Chinese IME (Ctrl+Shift+Space)',
		imeOff: 'Disable Chinese IME (Ctrl+Shift+Space)',
		keyboardShow: 'Show keyboard',
		keyboardHide: 'Hide keyboard',
		webBack: 'Back in web app', webForward: 'Forward in web app', webReload: 'Reload web page',
		captureDesktop: 'Desktop', captureApp: 'Current application', captureNone: 'Select one receiver',
		captureStop: 'Stop sharing', captureMic: 'Microphone', captureVideo: 'Camera', captureRemote: 'Remote app',
		captureFollow: 'Sharing follows manual switches between local views',
		captureContext: 'Open this page over trusted HTTPS or localhost',
		captureBrowser: 'Device capture is unavailable in this browser',
		captureReason: state => ({
			cameraDesktop: 'Select an application to use the isolated camera',
			webOrigin: 'Media input is disabled because WebKitGTK 4.1 cannot verify the requesting frame',
			cameraSource: 'No virtual camera at the source. Check v4l2loopback and mount permissions.',
			starting: 'Requesting permission', switching: 'Switching', sending: 'Waiting for device', on: 'Writing to device', stopping: 'Releasing',
			busy: 'Device in use by another connection', device: 'No device available', ended: 'Device disconnected', unavailable: 'Input unavailable for this connection',
			timeout: 'Device timed out', connection: 'Disconnected', sender: 'Sender failed', denied: 'Permission denied',
			policy: 'Disabled at source', plugin: 'Missing decoder', decode: 'Decode failed', write: 'Device write failed',
		})[state] || 'Sharing failed, try again',
		micOn: 'Mute microphone',
		micOff: 'Share microphone',
		cameraOn: 'Turn camera off',
		cameraOff: 'Share camera',
		uploadFile: 'Upload file to desktop',
		proxyTooltip: 'Proxy',
		terminalTooltip: 'Terminal',
		terminalConnecting: 'Connecting…',
		terminalDisconnected: 'Disconnected. Reconnecting. Input is off.',
		terminalExpired: 'Session ended. Started a new shell.',
		terminalExited: 'Terminal exited. Starting a new shell.',
		terminalTruncated: 'Some earlier terminal output is not shown.',
		terminalDisplaced: 'This terminal is open on another page. Click or press any key to take it back.',
		terminalFull: 'All 8 terminal sessions are in use. Close an idle terminal tab, then click or press any key to retry.',
		terminalError: 'Could not start the terminal. Click or press any key to retry.',
		consoleTooltip: 'Settings',
		minimize: 'Minimize',
		terminalBackgroundTranslucent: 'Translucent',
		terminalBackgroundOpaque: 'Opaque',
		terminalTranslucentBackground: 'Translucent background',
		terminalSwitchToOpaque: 'Switch to opaque background',
		terminalSwitchToTranslucent: 'Switch to translucent background',
		terminalPin: 'Pin terminal on top',
		terminalUnpin: 'Unpin terminal',
		terminalPinned: 'Terminal always on top',
		terminalRestore: 'Restore window position and size',
		terminalCopied: 'Copied',
		terminalCopyManually: 'Selection kept. Use Copy in the browser menu.',
		consoleTitle: 'Settings',
		proxyTitle: 'Proxy',
		consoleFrameTitle: 'iVnc Settings',
		proxyFrameTitle: 'iVnc Proxy',
		connectionMgmtTitle: 'Connection Management',
		clientFeatures: 'Client Browser Features',
		clientFeatureBrowser: 'Browser',
		clientFeaturePlatform: 'Platform',
		clientFeatureLanguage: 'Language',
		clientFeatureViewport: 'Viewport',
		clientFeatureScreen: 'Screen',
		clientFeatureDpr: 'DPR',
		clientFeatureCpu: 'CPU threads',
		clientFeatureMemory: 'Memory',
		clientFeatureTouch: 'Touch points',
		clientFeatureTimezone: 'Timezone',
		clientFeatureNetwork: 'Network',
		clientFeatureOnline: 'Online',
		clientFeatureWebgl: 'WebGL',
		clientFeatureUnknown: 'Unknown',
		networkPictureDelay: delay => `Picture delay: ${delay}`,
		networkReduced: 'Slow network: picture quality reduced',
		networkQualityGood: 'Network: Good',
		networkQualityFair: 'Network: Fair',
		networkQualityPoor: 'Network: Poor',
		networkQualityOffline: 'Offline',
		offline: 'Connection lost. Reconnecting…',
		reconnecting: 'Reconnecting…',
		restored: 'Connection restored.',
		accessEnded: 'Access ended.',
		administrator: 'You have been disconnected by an administrator. Please refresh to reconnect.',
		networkQualityUnknown: 'Network: Checking',
		networkQualityTooltip: (rtt, loss, fps, bitrate, jitter, type) => `RTT: ${rtt}\nLoss: ${loss}\nFPS: ${fps}\nBitrate: ${bitrate}\nJitter: ${jitter}\nType: ${type}`,
		currentConnectionsCount: n => `Current connections: ${n}`,
		connTime: 'Connected at',
		connDuration: 'Duration',
		connType: 'Type',
		noConnections: 'No connections',
		durationHM: (h, m) => `${h}h ${m}m`,
		durationM: m => `${m}m`,
		uploadFileTitle: 'Upload File',
		uploadPaused: 'Connection lost. Upload will resume automatically when reconnected.',
		uploadCancel: 'Cancel upload',
		uploadClose: 'Close',
		uploadSuccess: '✓ Upload succeeded',
		uploadSaved: 'Saved in the server’s upload folder.',
		uploadUnconfirmed: 'File sent. This older server cannot confirm it was saved.',
		uploadReason: reason => ({
			disabled: 'The server has disabled uploads.', too_large: 'The file exceeds the 512 MiB limit.',
			no_space: 'Not enough space on the server. Uploads over 512 MiB must leave at least 1 GiB free.',
			invalid_name: 'Invalid file name or path. Rename the file and try again.',
			invalid_request: 'Invalid upload request. Reload the page and try again.',
			create_failed: 'Cannot create the file. Check the server’s upload folder and write permissions.',
			write_failed: 'The server could not write the file. Check available disk space.',
			size_mismatch: 'The number of bytes received differs from the file size.',
			aborted: 'Upload cancelled.', replaced: 'Another upload replaced this one.',
			stalled: 'No upload progress for 30 seconds. Check your connection.',
			disconnected: 'Connection lost. Reconnect and upload again.',
			read_failed: 'Cannot read the local file or folder.', send_failed: 'Could not send the file. Try again.',
			legacy_empty: 'This older server cannot receive empty files.',
		})[reason] || 'Upload failed. Try again.',
		uploadFailed: '✗ Upload failed',
	},
};

const tt = (key, ...args) => t(MAIN_I18N, key, ...args);

const _liveTitles = new Set();
const _liveTexts = new Set();
function setLiveTitle(el, key, ...args) {
	if (!el) return;
	el._titleKey = key;
	el._titleArgs = args;
	el.title = tt(key, ...args);
	_liveTitles.add(el);
}
function setLiveText(el, key, ...args) {
	if (!el) return;
	el._textKey = key;
	el._textArgs = args;
	el.textContent = tt(key, ...args);
	_liveTexts.add(el);
}
onLangChange(() => {
	for (const el of Array.from(_liveTitles)) {
		if (!el.isConnected) { _liveTitles.delete(el); continue; }
		el.title = tt(el._titleKey, ...(el._titleArgs || []));
	}
	for (const el of Array.from(_liveTexts)) {
		if (!el.isConnected) { _liveTexts.delete(el); continue; }
		el.textContent = tt(el._textKey, ...(el._textArgs || []));
	}
});

function InitUI() {
	let style = document.createElement('style');
	style.textContent = `
	body {
		background-color: #000000;
		font-family: sans-serif;
		margin: 0;
		padding: 0;
		overflow: hidden;
		background-color: #000;
		color: #fff;
	}
	html.ivnc-gesture-navigation,
	html.ivnc-gesture-navigation body { overscroll-behavior-x: none; }

	#app {
		display: flex;
		flex-direction: column;
		height: calc(var(--vh, 1vh) * 100 - var(--ivnc-toolbar-height, 0px));
		height: calc(var(--ivnc-visible-height, 100dvh) - var(--ivnc-toolbar-height, 0px));
		position: relative;
		top: var(--ivnc-visible-top, 0px);
		left: var(--ivnc-visible-left, 0px);
		width: min(100%, var(--ivnc-visible-width, 100%));
	}

	.video-container {
		min-height: 0;
		min-width: 0;
		flex-grow: 1;
		flex-shrink: 1;
		display: flex;
		flex-direction: column;
		justify-content: center;
		align-items: center;
		height: 100%;
		width: 100%;
		position: relative;
		overflow: hidden;
	}
	.video-container:fullscreen { width: 100%; height: 100%; }

	.video-container video,
	.video-container #overlayInput{
		position: absolute;
		top: 0;
		left: 0;
		width: 100%;
		height: 100%;
	}

	.video-container video {
		object-fit: fill;
	}

	.video-container #overlayInput {
		opacity: 0;
		z-index: 3;
		touch-action: none;
		caret-color: transparent;
		background-color: transparent;
		color: transparent;
		pointer-events: auto;
		-webkit-user-select: none;
		border: none;
		outline: none;
		padding: 0;
		margin: 0;
	}

	.video-container #playButton {
		position: absolute;
		top: 50%;
		left: 50%;
		transform: translate(-50%, -50%);
		z-index: 1002;
	}

	.video-container .status-bar {
		box-sizing: border-box;
		position: absolute;
		bottom: 0;
		left: 0;
		width: 100%;
		padding: 5px;
		background-color: rgba(0, 0, 0, 0.7);
		color: #fff;
		text-align: center;
		z-index: 1001;
	}
	.video-container .status-bar.recovering {
		top: 0;
		bottom: auto;
		pointer-events: none;
	}

	.loading-text {
		margin-top: 1em;
	}

	.hidden {
		display: none !important;
	}

	#playButton {
		padding: 15px 30px;
		font-size: 1.5em;
		cursor: pointer;
		background-color: rgba(0, 0, 0, 0.5);
		color: white;
		border: 1px solid rgba(255, 255, 255, 0.3);
		border-radius: 3px;
		backdrop-filter: blur(5px);
	}
	.taskbar {
		position: fixed;
		bottom: 0;
		left: 0;
		width: 100%;
		height: 36px;
		background: rgba(30, 30, 30, 0.85);
		backdrop-filter: blur(8px);
		display: flex;
		align-items: center;
		padding: 0 4px;
		/* Keep running-task controls above the video connection status. */
		z-index: 1003;
		box-sizing: border-box;
		transform: translateY(100%);
		transition: transform 0.15s ease;
		pointer-events: auto;
	}
	.taskbar.visible {
		transform: translateY(0);
	}
	.taskbar.pinned {
		transform: translateY(0);
	}
	@media (prefers-reduced-motion: reduce) {
		.taskbar { transition: none; }
	}
	.taskbar-pin {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		margin: 0 4px 0 2px;
		border-radius: 4px;
		background: rgba(255, 255, 255, 0.08);
		color: #888;
		font-size: 14px;
		cursor: pointer;
		flex-shrink: 0;
		border: 1px solid transparent;
		transition: background 0.1s;
	}
	.taskbar-pin:hover {
		background: rgba(255, 255, 255, 0.15);
	}
	.taskbar-pin.active {
		color: #4c86e6;
		background: rgba(76, 134, 230, 0.2);
		border-color: rgba(76, 134, 230, 0.4);
	}
	.taskbar-pin.disabled {
		opacity: 0.4;
		cursor: not-allowed;
		pointer-events: none;
	}
	.taskbar-pin.uploading {
		animation: pulse 1.5s ease-in-out infinite;
	}
	@keyframes pulse {
		0%, 100% { opacity: 1; }
		50% { opacity: 0.5; }
	}
	.upload-toast {
		position: fixed;
		top: 20px;
		right: calc(20px + var(--ivnc-sidebar-width, 0px));
		min-width: 300px;
		max-width: 400px;
		background: rgba(30, 30, 30, 0.95);
		border: 1px solid rgba(255, 255, 255, 0.2);
		border-radius: 8px;
		padding: 16px;
		box-shadow: 0 4px 12px rgba(0, 0, 0, 0.5);
		z-index: 10000;
		color: #fff;
		font-family: system-ui, sans-serif;
		animation: slideIn 0.3s ease-out;
	}
	@keyframes slideIn {
		from {
			transform: translateX(400px);
			opacity: 0;
		}
		to {
			transform: translateX(0);
			opacity: 1;
		}
	}
	.upload-toast.success {
		border-color: rgba(76, 175, 80, 0.5);
	}
	.upload-toast.error {
		border-color: rgba(244, 67, 54, 0.5);
	}
	.upload-toast-header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		margin-bottom: 8px;
	}
	.upload-toast-title {
		font-size: 14px;
		font-weight: 600;
		color: #fff;
	}
	.upload-toast-close {
		background: none;
		border: none;
		color: rgba(255, 255, 255, 0.6);
		cursor: pointer;
		font-size: 18px;
		padding: 0;
		width: 20px;
		height: 20px;
		line-height: 20px;
		text-align: center;
	}
	.upload-toast-close:hover {
		color: #fff;
	}
	.upload-toast-filename {
		font-size: 12px;
		color: rgba(255, 255, 255, 0.8);
		margin-bottom: 8px;
		word-break: break-all;
	}
	.upload-toast-progress {
		width: 100%;
		height: 4px;
		background: rgba(255, 255, 255, 0.1);
		border-radius: 2px;
		overflow: hidden;
		margin-bottom: 8px;
	}
	.upload-toast-progress-bar {
		height: 100%;
		background: linear-gradient(90deg, #4c86e6, #5ea3f5);
		border-radius: 2px;
		transition: width 0.3s ease;
	}
	.upload-toast-info {
		font-size: 11px;
		color: rgba(255, 255, 255, 0.6);
		display: flex;
		justify-content: space-between;
	}
	.upload-toast-path {
		font-size: 12px;
		color: #4caf50;
		margin-top: 8px;
		padding: 8px;
		background: rgba(76, 175, 80, 0.1);
		border-radius: 4px;
		word-break: break-all;
	}
	.upload-toast-error {
		font-size: 12px;
		color: #f44336;
		margin-top: 8px;
	}
	.taskbar-conn {
		position: absolute;
		right: 8px;
		top: 0;
		padding: 0 4px;
		font-size: 11px;
		line-height: 36px;
		color: rgba(255, 255, 255, 0.7);
		white-space: nowrap;
		user-select: none;
		pointer-events: none;
	}
	.taskbar-network-quality {
		position: absolute;
		right: 42px;
		top: 6px;
		height: 24px;
		padding: 0 8px;
		border-radius: 4px;
		font-size: 11px;
		line-height: 24px;
		font-family: system-ui, sans-serif;
		font-weight: 600;
		white-space: nowrap;
		user-select: none;
		pointer-events: auto;
		cursor: default;
		color: rgba(255, 255, 255, 0.86);
		background: rgba(148, 163, 184, 0.22);
		border: 1px solid rgba(148, 163, 184, 0.35);
	}
	.taskbar-network-quality.good {
		background: rgba(34, 197, 94, 0.22);
		border-color: rgba(34, 197, 94, 0.45);
		color: #bbf7d0;
	}
	.taskbar-network-quality.fair {
		background: rgba(234, 179, 8, 0.22);
		border-color: rgba(234, 179, 8, 0.45);
		color: #fef3c7;
	}
	.taskbar-network-quality.poor {
		background: rgba(239, 68, 68, 0.24);
		border-color: rgba(239, 68, 68, 0.52);
		color: #fecaca;
	}
	.taskbar-network-quality.offline {
		background: rgba(107, 114, 128, 0.22);
		border-color: rgba(107, 114, 128, 0.35);
		color: rgba(255, 255, 255, 0.58);
	}
	.taskbar-trigger {
		position: fixed;
		bottom: 0;
		left: 0;
		width: 100%;
		height: 6px;
		z-index: 999;
	}
	.taskbar-item {
		display: inline-flex;
		align-items: center;
		display: flex;
		align-items: center;
		height: 28px;
		padding: 0 12px;
		margin: 0 2px;
		border-radius: 4px;
		background: rgba(255, 255, 255, 0.08);
		color: #ccc;
		font-size: 12px;
		font-family: system-ui, sans-serif;
		cursor: pointer;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		min-width: 120px;
		max-width: 200px;
		user-select: none;
		border: 1px solid transparent;
		transition: background 0.1s;
	}
	.taskbar-item:hover {
		background: rgba(255, 255, 255, 0.15);
	}
	.taskbar-item.focused {
		background: rgba(76, 134, 230, 0.35);
		color: #fff;
		border-color: rgba(76, 134, 230, 0.6);
	}
	.taskbar-app-dot {
		flex-shrink: 0;
		width: 7px;
		height: 7px;
		margin-right: 6px;
		border-radius: 50%;
		background: #64748b;
	}
	.taskbar-app-dot.connecting { background: #f59e0b; }
	.taskbar-app-dot.connected { background: #22c55e; }
	/* Stream tabs: laid over the video, below the taskbar and overlays. */
	.app-streams {
		position: fixed;
		z-index: 990;
		visibility: hidden;
		pointer-events: none;
		inset: auto;
	}
	.app-stream {
		position: absolute;
		inset: 0;
		background: #000;
	}
	.app-stream.active {
		visibility: visible;
		pointer-events: auto;
	}
	/* Hover previews read the frame's video. WebKit pauses fully transparent
	   or hidden media, so keep the layer rendered but imperceptible. */
	.app-stream.peek {
		visibility: visible;
		opacity: 0.01;
		pointer-events: none;
	}
	.app-stream iframe {
		width: 100%;
		height: 100%;
		border: 0;
		display: block;
	}
	.app-stream-status {
		position: absolute;
		inset: 0;
		display: flex;
		align-items: center;
		justify-content: center;
		color: rgba(255, 255, 255, 0.75);
		font: 14px system-ui, sans-serif;
		pointer-events: none;
	}
	.web-terminal-modal {
		position: fixed;
		left: var(--ivnc-overlay-center-left, 50%);
		top: var(--ivnc-overlay-center-top, 50%);
		width: var(--ivnc-terminal-width, min(920px, calc(100vw - 48px)));
		height: var(--ivnc-terminal-height, min(560px, calc(100vh - 96px)));
		min-width: 320px;
		min-height: 240px;
		z-index: 1800;
		display: flex;
		flex-direction: column;
		transform: translate(-50%, -50%) scale(var(--ivnc-modal-scale, 1));
		transform-origin: center center;
		background: #101214;
		border: 1px solid rgba(255, 255, 255, 0.18);
		border-radius: 8px;
		box-shadow: 0 18px 48px rgba(0, 0, 0, 0.55);
		overflow: hidden;
	}
	.web-terminal-modal.minimized {
		display: none;
	}
	.web-terminal-floating { box-sizing: border-box; }
	.web-terminal-floating > .web-terminal-header { cursor: grab; touch-action: none; user-select: none; }
	.web-terminal-floating.window-interacting > .web-terminal-header { cursor: grabbing; }
	.web-terminal-floating .web-terminal-actions { position: relative; z-index: 4; }
	.web-terminal-floating[data-terminal-pinned="true"] { z-index: 1900; }
	.web-terminal-action:focus-visible { outline: 2px solid #8bbcff; outline-offset: 1px; }
	.web-terminal-resize { position: absolute; z-index: 3; touch-action: none; }
	.resize-n, .resize-s { left: var(--terminal-resize-corner); right: var(--terminal-resize-corner); height: var(--terminal-resize-hit); cursor: ns-resize; }
	.resize-n { top: 0; } .resize-s { bottom: 0; }
	.resize-e, .resize-w { top: var(--terminal-resize-corner); bottom: var(--terminal-resize-corner); width: var(--terminal-resize-hit); cursor: ew-resize; }
	.resize-e { right: 0; } .resize-w { left: 0; }
	.resize-ne, .resize-nw, .resize-se, .resize-sw { width: var(--terminal-resize-corner); height: var(--terminal-resize-corner); }
	.resize-ne { right: 0; top: 0; cursor: nesw-resize; }
	.resize-nw { left: 0; top: 0; cursor: nwse-resize; }
	.resize-se { right: 0; bottom: 0; cursor: nwse-resize; }
	.resize-sw { left: 0; bottom: 0; cursor: nesw-resize; }
	.resize-se::after { content: ''; position: absolute; right: 3px; bottom: 3px; width: 4px; height: 4px; border-right: 1px solid #718096; border-bottom: 1px solid #718096; }
	.console-dialog-shield { position: fixed; inset: 0; z-index: 1940; touch-action: none; }
	.console-dialog-shield[hidden] { display: none; }
	.web-console-modal.has-child-dialog { z-index: 1950; }
	.web-terminal-header {
		height: 34px;
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 0 8px 0 12px;
		background: #1b1f23;
		border-bottom: 1px solid rgba(255, 255, 255, 0.1);
		color: #e5e7eb;
		font: 12px system-ui, sans-serif;
		flex-shrink: 0;
	}
	.web-terminal-title {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.web-terminal-status {
		color: #8bd18b;
		white-space: nowrap;
	}
	.web-terminal-status.error {
		color: #ff8f8f;
	}
	.web-terminal-retry {
		position: absolute;
		inset: 40px 0 0;
		z-index: 2;
		border: 0;
		padding: 24px;
		background: rgba(5, 6, 7, 0.86);
		color: #e5e7eb;
		font: 14px/1.6 system-ui, sans-serif;
		cursor: pointer;
	}
	.web-terminal-retry:focus-visible { outline: 2px solid #8bbcff; outline-offset: -4px; }
	.web-terminal-actions {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	.web-terminal-action {
		width: 24px;
		height: 24px;
		border: 0;
		border-radius: 4px;
		background: rgba(255, 255, 255, 0.08);
		color: #d1d5db;
		cursor: pointer;
		line-height: 1;
	}
	.web-terminal-action:hover {
		background: rgba(255, 255, 255, 0.16);
		color: #fff;
	}
	.web-terminal-modal[data-terminal-background] .web-terminal-action {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		padding: 0;
		flex: 0 0 24px;
	}
	.web-terminal-background[aria-pressed="true"] .web-terminal-background-solid { display: none; }
	.web-terminal-pin { transition: background-color 150ms ease, color 150ms ease; }
	.web-terminal-pin > svg { transform: rotate(-35deg); transition: transform 150ms ease; }
	.web-terminal-pin[aria-pressed="true"] { color: #a6ccff; background: #2b4c76; }
	.web-terminal-pin[aria-pressed="true"] > svg { transform: rotate(0deg); }
	.web-terminal-pin[aria-pressed="true"]:hover,
	.web-terminal-pin[aria-pressed="true"]:focus-visible { color: #c4deff; background: #355d8e; }
	.web-terminal-pin[aria-pressed="true"]:active { color: #c4deff; background: #244268; }
	.window-notice {
		position: absolute; z-index: 4; top: 50%; left: 50%; transform: translate(-50%, -50%);
		width: max-content; max-width: min(440px, calc(100% - 20px)); box-sizing: border-box;
		pointer-events: none; text-align: center; white-space: pre-line; overflow-wrap: anywhere;
		font: 14px/1.45 system-ui, sans-serif; color: #fff;
	}
	.window-notice.shown {
		background: #1e293bf2; border: 1px solid #52647b; border-radius: 10px;
		padding: 10px 14px; box-shadow: 0 3px 14px #0005;
	}
	.window-notice small { color: #cbd5e1; font-size: 13px; }
	.window-notice [role=status] + div { display: flex; flex-wrap: wrap; gap: 8px; justify-content: center; margin-top: 10px; }
	.window-notice button {
		pointer-events: auto; cursor: pointer; touch-action: manipulation; min-height: 44px;
		border: 1px solid #52647b; border-radius: 6px; background: #283649; color: inherit;
		padding: 5px 10px; font: inherit;
	}
	.window-notice button:first-child { background: #e0f2fe; color: #0c4a6e; }
	.window-notice button:focus-visible { outline: 2px solid #7dd3fc; outline-offset: 2px; }
	.app-stream.preview .window-notice.shown { top: calc(50% + 14px); padding: 3px 5px; font-size: 12px; max-width: 100%; }
	/* Without a window there is nothing to fit; the advice returns with it. */
	body:has(.window-notice.shown, .app-notice) .display-notice:not(.app-notice),
	body:has(.app-notice) .window-notice { display: none; }
	body:has(.web-terminal-modal:not(.minimized), dialog[open], .download-panel, .upload-toast,
		:is(.toolbar-app-menu, .toolbar-rename, .toolbar-notice, .toolbar-info, .toolbar-more-menu,
			.toolbar-hover-preview, .clipboard-assist, #capture-notice):not([hidden]),
		.pwd-overlay, .update-overlay, .force-update-modal) :is(.window-notice, .app-notice) { display: none; }
	.display-notice {
        position: fixed; z-index: 995; top: max(10px, env(safe-area-inset-top));
        left: calc((100% - var(--ivnc-sidebar-width, 0px)) / 2); transform: translateX(-50%);
        width: max-content; max-width: calc(100% - var(--ivnc-sidebar-width, 0px) - 20px);
        box-sizing: border-box; display: grid; grid-template-columns: 1fr auto auto;
        align-items: center; gap: 4px 10px; padding: 8px 10px 8px 14px;
        background: #1e293b; color: #fff; border: 1px solid #52647b; border-radius: 10px;
        box-shadow: 0 3px 14px #0005; font: 14px/1.4 system-ui,sans-serif;
    }
    .display-notice small { grid-column: 1 / -1; color: #cbd5e1; }
    .display-notice button { border: 0; border-radius: 6px; min-height: 34px; padding: 5px 9px; font: inherit; cursor: pointer; }
    .display-notice button:focus-visible { outline: 2px solid #7dd3fc; outline-offset: 2px; }
    .display-notice-action { background: #e0f2fe; color: #0c4a6e; }
    .display-notice .display-notice-close { color: inherit; background: transparent; font-size: 20px; min-width: 34px; }
    @media (max-width: 540px) {
        .display-notice { grid-template-columns: 1fr auto; }
        .display-notice small { grid-row: 2; }
        .display-notice-action { grid-row: 3; justify-self: start; }
        .display-notice-close { grid-column: 2; grid-row: 1; }
    }
	.display-notice.app-notice {
		transform: none; max-width: none; grid-template-columns: minmax(0, 1fr) auto;
		align-items: start; padding: 4px; gap: 0; text-align: left;
	}
	.app-notice .app-notice-open {
		background: transparent; color: inherit; text-align: inherit;
		display: grid; align-items: center; gap: 2px 9px;
		grid-template-columns: 32px minmax(0, 1fr) auto;
	}
	.app-notice .app-notice-open:hover { background: #ffffff0d; }
	.app-notice-icon {
		grid-row: 1 / 4; display: grid; place-items: center; align-self: start;
		height: 32px; border-radius: 8px; overflow: hidden;
		background: #354861; color: #c3ddff; font-weight: 600; font-size: 18px;
	}
	.app-notice-name, .app-notice strong { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
	.app-notice-name, .app-notice-more { color: #cbd5e1; font-size: 12px; }
	.app-notice strong, .app-notice-body { grid-column: 2 / -1; }
	.app-notice-body { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2;
		overflow-wrap: anywhere; overflow: hidden; color: #e2e8f0; }
	.app-notice-body:empty, .app-notice strong:empty { display: none; }
	#capture-notice { position: fixed; z-index: 10005; top: max(8px, env(safe-area-inset-top)); left: calc((100% - var(--ivnc-sidebar-width, 0px)) / 2); transform: translateX(-50%);
		max-width: calc((100vw - var(--ivnc-sidebar-width, 0px)) * .92); width: max-content; padding: 6px 8px 6px 12px; color: #fff; background: #522024; border: 1px solid #bd636a;
		border-radius: 10px; font: 13px/1.5 system-ui,sans-serif; box-shadow: 0 2px 12px #0004; overflow-wrap: anywhere; }
	#capture-notice button { margin-left: 10px; border: 0; border-radius: 6px; padding: 5px 9px; color: #42171b; background: white; cursor: pointer; }
	#mic-toggle:disabled, #camera-toggle:disabled { opacity: .45; cursor: default; }
	#mic-toggle[aria-pressed="true"], #camera-toggle[aria-pressed="true"] { color: #ffd0d0; background: #5e2020; }
	#mic-toggle[aria-pressed="true"]:hover, #camera-toggle[aria-pressed="true"]:hover { background: #702828; }
	#mic-toggle.capture-error, #camera-toggle.capture-error { color: #ffb347; }
	@media (prefers-reduced-motion: reduce) {
		.web-terminal-pin, .web-terminal-pin > svg { transition: none; }
	}
	.web-terminal-body {
		flex: 1;
		min-height: 0;
		padding: 8px;
		background: #050607;
	}
	.web-terminal-body .xterm {
		height: 100%;
	}
	/* Only the PTY terminal carries this attribute; console/proxy share the
	   base modal styles. Paint the background once to avoid stacked alpha. */
	.web-terminal-modal[data-terminal-background] {
		background: #050607;
	}
	.web-terminal-modal[data-terminal-background="translucent"] {
		background: rgba(5, 6, 7, 0.85);
	}
	.web-terminal-modal[data-terminal-background="translucent"] > .web-terminal-header {
		background: rgba(27, 31, 35, 0.35);
	}
	.web-terminal-modal[data-terminal-background] > .web-terminal-body,
	.web-terminal-modal[data-terminal-background] .xterm-viewport {
		background: transparent;
	}
	/* A finger swipe scrolls the viewport. The screen sits above it and would
	   otherwise receive the gesture as a text selection. */
	.web-terminal-modal .xterm-screen {
		touch-action: pan-y;
	}
	.web-terminal-modal[data-terminal-background] .web-terminal-title {
		overflow: hidden;
	}
	.web-terminal-modal[data-terminal-background] .web-terminal-title > svg,
	.web-terminal-modal[data-terminal-background] .web-terminal-title > span:first-of-type,
	.web-terminal-modal[data-terminal-background] .web-terminal-actions {
		flex-shrink: 0;
	}
	.web-terminal-modal[data-terminal-background] .web-terminal-status {
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.web-console-modal {
		box-sizing: border-box;
		width: var(--ivnc-console-width, min(1080px, calc(100vw - 48px)));
		height: var(--ivnc-console-height, min(720px, calc(100vh - 96px)));
		min-width: 0;
		min-height: 0;
		background: #101214;
		border-color: transparent;
	}
	.web-console-body {
		padding: 0;
		background: #101214;
	}
	.web-settings-modal {
		box-sizing: border-box;
		min-width: 0;
		min-height: 0;
		width: min(var(--ivnc-console-width, 1080px), calc(var(--ivnc-settings-visible-width, 100vw) - 16px));
		height: min(var(--ivnc-console-height, 720px), calc(var(--ivnc-settings-visible-height, 100dvh) - 16px));
	}
	.web-console-frame {
		width: 100%;
		height: 100%;
		border: 0;
		display: block;
		background: #101214;
	}
	.web-settings-modal.app-dialog-only {
		inset: var(--ivnc-settings-visible-top, 0px) 0 auto;
		width: 100%; height: var(--ivnc-settings-visible-height, 100dvh);
		transform: none; border: 0; border-radius: 0; box-shadow: none;
		z-index: 1950; background: transparent;
	}
	.web-settings-modal.app-dialog-only > .web-terminal-header { display: none; }
	.web-settings-modal.app-dialog-only .web-console-body,
	.web-settings-modal.app-dialog-only .web-console-frame { background: transparent; }
	.connect-page {
		position: fixed;
		inset: 0;
		background: #1a1a2e;
		color: #fff;
		padding: 20px;
		overflow-y: auto;
		z-index: 3000;
	}
	.connect-header {
		display: flex;
		align-items: center;
		margin-bottom: 20px;
		font-size: 20px;
		font-weight: 600;
	}
	.connect-back {
		margin-right: 12px;
		cursor: pointer;
		font-size: 24px;
	}
	.connection-list {
		max-width: 800px;
	}
	.connection-item {
		background: rgba(255,255,255,0.05);
		border-radius: 8px;
		padding: 16px;
		margin-bottom: 12px;
	}
	.ipv4-display {
		display: inline-flex;
		align-items: center;
		margin-right: 4px;
		padding: 5px 10px;
		border-radius: 4px;
		background: rgba(255, 255, 255, 0.08);
		color: #888;
		font-size: 12px;
		cursor: pointer;
		font-family: monospace;
		flex-shrink: 0;
	}
	.conn-ip {
		font-size: 16px;
		font-weight: 600;
		color: #4c86e6;
		margin-bottom: 8px;
		font-family: monospace;
	}
	.conn-info {
		font-size: 12px;
		color: rgba(255,255,255,0.7);
		margin-bottom: 6px;
		display: flex;
		gap: 12px;
		flex-wrap: wrap;
	}
	.client-features {
		margin-top: 10px;
		padding-top: 10px;
		border-top: 1px solid rgba(255,255,255,0.08);
	}
	.client-features-title {
		margin-bottom: 8px;
		font-size: 12px;
		font-weight: 600;
		color: rgba(255,255,255,0.86);
	}
	.client-features-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
		gap: 6px 12px;
		font-size: 12px;
		color: rgba(255,255,255,0.72);
	}
	.client-feature-label {
		color: rgba(255,255,255,0.48);
		margin-right: 6px;
	}
	.client-feature-value {
		word-break: break-word;
	}
	`;
  document.head.appendChild(style);
}

function updateIPv4Display(ip) {
	let el = window._ipv4Element;
	if (!el) {
		const connEl = document.getElementById('conn-indicator');
		if (!connEl || !connEl.parentNode) return;
		el = document.createElement('div');
		el.className = 'ipv4-display';
		connEl.parentNode.insertBefore(el, connEl);
		window._ipv4Element = el;
	}
	if (ip && ip !== '--' && ip !== 'null') {
		el.textContent = ip;
		el.style.display = 'inline-flex';
		el.onclick = () => window.open(`https://ping.pe/${ip}`, '_blank');
		window._currentIPv4 = ip;
		console.log('[IPv4] Display updated:', ip);
	} else {
		el.style.display = 'none';
	}
}

async function fetchInitialIPv4() {
	try {
		const resp = await fetch('/api/ipv4');
		if (!resp.ok) {
			console.warn('[IPv4] API returned:', resp.status);
			return;
		}
		const data = await resp.json();
		console.log('[IPv4] API response:', data);
		if (data.ipv4) updateIPv4Display(data.ipv4);
	} catch (e) {
		console.warn('[IPv4] Failed to fetch:', e);
	}
}

function getBasePath() {
	const pathname = window.location.pathname;
	return pathname.slice(0, pathname.lastIndexOf("/") + 1);
}

function clampNumber(value, min, max) {
	return Math.max(min, Math.min(max, value));
}

function usesCoarseOverlayPointer() {
	return !!navigator.maxTouchPoints || window.matchMedia?.('(pointer: coarse)')?.matches === true;
}

function getOverlayViewportMetrics() {
	const visual = window.visualViewport;
	if (visual && Math.abs(visual.scale - 1) >= .01) return null;
	const column = parseFloat(document.documentElement.style.getPropertyValue('--ivnc-sidebar-width')) || 0;
	return {
		width: (visual?.width ?? window.innerWidth) - column,
		height: visual?.height ?? window.innerHeight,
		left: visual?.offsetLeft ?? 0,
		top: visual?.offsetTop ?? 0,
		coarse: usesCoarseOverlayPointer(),
	};
}

function updateSettingsViewport(providedMetrics) {
	const metrics = providedMetrics && Number.isFinite(providedMetrics.width) ? providedMetrics : getOverlayViewportMetrics();
	if (!metrics) return null;
	const style = document.documentElement.style;
	style.setProperty('--ivnc-settings-visible-width', `${metrics.width}px`);
	style.setProperty('--ivnc-settings-visible-height', `${metrics.height}px`);
	style.setProperty('--ivnc-settings-visible-top', `${metrics.top}px`);
	style.setProperty('--ivnc-settings-visible-left', `${metrics.left}px`);
	style.setProperty('--ivnc-overlay-center-left', `${metrics.left + metrics.width / 2}px`);
	style.setProperty('--ivnc-overlay-center-top', `${metrics.top + metrics.height / 2}px`);
	return metrics;
}

let overlayLayoutKey = '';
function updateOverlayModalScale() {
	// Browser controls use CSS pixels, independently of the remote video. CSS
	// transforms also break xterm's cell-based pointer/selection coordinates.
	const scale = 1;
	const metrics = getOverlayViewportMetrics();
	if (!metrics) return;
	const sizes = computeOverlaySizes(metrics);
	const terminalWidth = sizes.terminal.width / scale;
	const terminalHeight = sizes.terminal.height / scale;
	const consoleWidth = sizes.console.width / scale;
	const consoleHeight = sizes.console.height / scale;
	const rootStyle = document.documentElement.style;
	updateSettingsViewport(metrics);
	rootStyle.setProperty('--ivnc-modal-scale', scale.toFixed(3));
	rootStyle.setProperty('--ivnc-terminal-width', `${terminalWidth.toFixed(1)}px`);
	rootStyle.setProperty('--ivnc-terminal-height', `${terminalHeight.toFixed(1)}px`);
	rootStyle.setProperty('--ivnc-console-width', `${consoleWidth.toFixed(1)}px`);
	rootStyle.setProperty('--ivnc-console-height', `${consoleHeight.toFixed(1)}px`);
	document.documentElement.dataset.ivncOverlayAdaptive = String(sizes.console.adaptive || sizes.terminal.adaptive);
	// Caret and scroll notifications can remeasure the same work area during a
	// captured terminal drag. Only an actual geometry change ends that gesture.
	const area = document.querySelector('.video-container')?.getBoundingClientRect();
	const round = value => Math.round((value ?? 0) * 100) / 100;
	const layoutKey = [round(metrics.width), round(metrics.height), round(metrics.left), round(metrics.top), metrics.coarse, scale,
		area?.left, area?.top, area?.right, area?.bottom].join(':');
	if (layoutKey !== overlayLayoutKey) {
		overlayLayoutKey = layoutKey;
		window.dispatchEvent(new Event('ivnc-overlay-layout'));
	}
}

function installOverlayModalInputGuard() {
    installOverlayGuard(updateOverlayModalScale, updateSettingsViewport);
}

function registerOverlayController(controller) {
	installOverlayModalInputGuard();
	if (!window.__ivncOverlayControllers) window.__ivncOverlayControllers = [];
	window.__ivncOverlayControllers.push(controller);
	return controller;
}

function unregisterOverlayController(controller) {
	const controllers = window.__ivncOverlayControllers;
	if (!controllers) return;
	const index = controllers.indexOf(controller);
	if (index >= 0) controllers.splice(index, 1);
}

function minimizeOverlayControllersExcept(activeController = null) {
    minimizeOtherOverlays(activeController);
}

function createWebTerminalController(firstSignal) {
	installOverlayModalInputGuard();
	let modal = null;
	let terminal = null;
	let fitAddon = null;
	let session = null;
	let resizeObserver = null;
	let resizeTimer = null;
	let floating = null;
	let terminalBtn = null;
	let destroyed = false;
	let controller = null;
	const backgroundStorageKey = 'ivnc.terminal.background';
	let backgroundMode = readBackgroundMode();
	let selectionCopy = 0;
	let copyStatusTimer = null;
	const unsubscribeTerminalLanguage = onLangChange(() => { renderTerminalActions(); session?.render(); });
	window.addEventListener('storage', handleBackgroundStorage);

	const terminalSvgSmall = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>`;

	function readBackgroundMode() {
		try {
			return window.localStorage.getItem(backgroundStorageKey) === 'opaque' ? 'opaque' : 'translucent';
		} catch (_) {
			return 'translucent';
		}
	}

	function renderTerminalActions() {
		if (!modal) return;
		modal.dataset.terminalBackground = backgroundMode;
		const translucent = backgroundMode === 'translucent';
		const button = modal.querySelector('#web-terminal-background');
		button.title = `${tt(translucent ? 'terminalBackgroundTranslucent' : 'terminalBackgroundOpaque')} · ${tt(translucent ? 'terminalSwitchToOpaque' : 'terminalSwitchToTranslucent')}`;
		// Keep the accessible name stable while aria-pressed describes the mode.
		button.setAttribute('aria-label', tt('terminalTranslucentBackground'));
		button.setAttribute('aria-pressed', String(translucent));
		const minimizeButton = modal.querySelector('#web-terminal-minimize');
		minimizeButton.title = tt('minimize');
		minimizeButton.setAttribute('aria-label', tt('minimize'));
		const pinButton = modal.querySelector('#web-terminal-pin');
		pinButton.title = tt(floating?.isPinned() ? 'terminalUnpin' : 'terminalPin');
		pinButton.setAttribute('aria-label', tt('terminalPinned'));
		pinButton.setAttribute('aria-pressed', String(!!floating?.isPinned()));
		const restoreButton = modal.querySelector('#web-terminal-restore');
		restoreButton.title = tt('terminalRestore');
		restoreButton.setAttribute('aria-label', tt('terminalRestore'));
	}

	function handleBackgroundStorage(event) {
		if (event.key !== backgroundStorageKey && event.key !== null) return;
		try {
			if (event.storageArea !== window.localStorage) return;
		} catch (_) {
			return;
		}
		backgroundMode = readBackgroundMode();
		renderTerminalActions();
	}

	function setButton(btn) {
		terminalBtn = btn;
	}

	function setStatus(text, isError = false) {
		clearTimeout(copyStatusTimer);
		const status = modal?.querySelector('.web-terminal-status');
		if (!status) return;
		status.textContent = text;
		status.classList.toggle('error', isError);
	}

	function ensureModal() {
		if (destroyed) return;
		if (modal) return;
		// index.html loads this entry dynamically, so Vite cannot attach its
		// extracted CSS. Install the complete xterm styles before opening it.
		if (!document.getElementById('ivnc-terminal-styles')) {
			const style = document.createElement('style');
			style.id = 'ivnc-terminal-styles';
			style.textContent = terminalStyles;
			document.head.appendChild(style);
		}
		updateOverlayModalScale();

		modal = document.createElement('div');
		modal.className = 'web-terminal-modal minimized';
		modal.innerHTML = `
			<div class="web-terminal-header">
				<div class="web-terminal-title">${terminalSvgSmall}<span>Terminal</span><span class="web-terminal-status" role="status"></span></div>
				<div class="web-terminal-actions">
					<button class="web-terminal-action web-terminal-background" id="web-terminal-background" type="button"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true" focusable="false"><path d="M6 4h6v16H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z" fill="currentColor" stroke="none"/><path class="web-terminal-background-solid" d="M12 4h6a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-6Z" fill="currentColor" stroke="none"/><rect x="4" y="4" width="16" height="16" rx="2"/></svg></button>
					<button class="web-terminal-action web-terminal-pin" id="web-terminal-pin" type="button"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false"><path d="M9 3h6l-1 6 4 4v2H6v-2l4-4-1-6Z"/><path d="M12 15v7"/></svg></button>
					<button class="web-terminal-action" id="web-terminal-restore" type="button"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false"><path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/></svg></button>
					<button class="web-terminal-action" id="web-terminal-minimize" type="button" title="${tt('minimize')}">_</button>
				</div>
			</div>
			<div class="web-terminal-body" id="web-terminal-body"></div>
			<button type="button" class="web-terminal-retry" hidden></button>
		`;
		renderTerminalActions();
		document.body.appendChild(modal);
		modal.querySelector('#web-terminal-pin').addEventListener('click', event => {
			event.stopPropagation();
			floating.setPinned(!floating.isPinned()); renderTerminalActions();
			if (event.detail > 0) terminal?.focus();
		});
		modal.querySelector('#web-terminal-restore').addEventListener('click', event => {
			event.stopPropagation();
			floating.resetGeometry();
			if (event.detail > 0) terminal?.focus();
		});
		modal.querySelector('#web-terminal-background').addEventListener('click', (event) => {
			event.stopPropagation();
			backgroundMode = backgroundMode === 'translucent' ? 'opaque' : 'translucent';
			try {
				window.localStorage.setItem(backgroundStorageKey, backgroundMode);
			} catch (_) {
				// Keep the in-memory choice when browser storage is unavailable.
			}
			renderTerminalActions();
			// Mouse users can keep typing; keyboard users retain the button focus.
			if (event.detail > 0) terminal?.focus();
		});
		modal.querySelector('.web-terminal-actions').addEventListener('keydown', (event) => {
			event.stopPropagation();
		});
		modal.querySelector('#web-terminal-minimize').addEventListener('click', (e) => {
			e.stopPropagation();
			minimize();
		});

		terminal = new Terminal({
			allowTransparency: true,
			cursorBlink: true,
			convertEol: true,
			screenReaderMode: false,
			fontFamily: '"JetBrains Mono", "Cascadia Mono", "SFMono-Regular", Consolas, monospace',
			fontSize: 13,
			theme: {
				background: 'rgba(5, 6, 7, 0)',
				foreground: '#e5e7eb',
				cursor: '#f4f4f5',
				selectionBackground: '#315a8c',
				black: '#0b0f10',
				red: '#ef4444',
				green: '#22c55e',
				yellow: '#eab308',
				blue: '#3b82f6',
				magenta: '#d946ef',
				cyan: '#06b6d4',
				white: '#e5e7eb',
			},
		});
		fitAddon = new FitAddon();
		terminal.loadAddon(fitAddon);
		const body = modal.querySelector('#web-terminal-body');
		terminal.open(body);
		installTerminalTouchScroll(terminal, modal.querySelector('.xterm-screen'));
		floating = createFloatingWindow({
			modal,
			getScale: () => Number(getComputedStyle(document.documentElement).getPropertyValue('--ivnc-modal-scale')) || 1,
			getBounds: () => {
				const area = document.querySelector('.video-container')?.getBoundingClientRect();
				const metrics = getOverlayViewportMetrics() || { left: 0, top: 0, width: innerWidth, height: innerHeight };
				const visibleRight = metrics.left + metrics.width, visibleBottom = metrics.top + metrics.height;
				const left = Math.max(0, area?.left || 0, metrics.left) + 8;
				const top = Math.max(0, area?.top || 0, metrics.top) + 8;
				const right = Math.min(visibleRight, area?.right || visibleRight) - 8;
				const bottom = Math.min(visibleBottom, area?.bottom || visibleBottom) - 8;
				return { left, top, right: Math.max(left + 1, right), bottom: Math.max(top + 1, bottom) };
			},
			getDefaultSize: ({ width, height }) => computeTerminalOverlaySize({
				width, height, coarse: usesCoarseOverlayPointer(),
				referenceWidth: getOverlayViewportMetrics()?.width ?? innerWidth,
			}),
			getLimits: () => {
				const screen = modal.querySelector('.xterm-screen');
				const cellWidth = screen?.clientWidth / terminal.cols || 8;
				const cellHeight = screen?.clientHeight / terminal.rows || 17;
				return { maxWidth: cellWidth * 400 + 18, maxHeight: cellHeight * 160 + 52 };
			},
			onResize: () => { clearTimeout(resizeTimer); resizeTimer = null; fitAndResize(); },
			onInteraction: () => { releaseOverlayInput(); terminal?.focus(); },
		});
		renderTerminalActions();
		modal.addEventListener('pointerdown', (event) => {
			if (!event.target.closest('.web-terminal-actions')) terminal?.focus();
			if (event.isPrimary && event.button === 0 && event.pointerType !== 'touch' && event.target.closest('.xterm-screen')) {
				++selectionCopy;
				// xterm can omit onSelectionChange when the same range is selected
				// again after clearSelection(). Finish on release in that case too.
				window.addEventListener('mouseup', copyCompletedSelection);
			}
		});
		modal.addEventListener('pointercancel', cancelSelectionCopy);
		window.addEventListener('blur', cancelSelectionCopy);
		body.addEventListener('keydown', handleTerminalShortcut);
		body.addEventListener('paste', handleTerminalPaste);
		session = createTerminalSession({
			term: terminal, tt, setStatus, firstSignal,
			retryButton: modal.querySelector('.web-terminal-retry'),
		});
		terminal.onSelectionChange(copyCompletedSelection);

		resizeObserver = new ResizeObserver(() => queueResize());
		resizeObserver.observe(body);
	}

	function installTerminalTouchScroll(term, screen) {
		if (!screen) return;
		// xterm on iOS, including iPad desktop mode, listens to pointer events
		// as mouse events and turns a finger drag into a text selection.
		const touch = new Map();
		const slop = 8;
		const cellHeight = () => {
			const height = screen.clientHeight / (term.rows || 1);
			return height > 0 ? height : 17;
		};
		const stopSelection = (event) => {
			event.stopPropagation();
			if (event.cancelable) event.preventDefault();
			term.clearSelection();
		};
		screen.addEventListener('pointerdown', (event) => {
			if (event.pointerType !== 'touch' || event.button !== 0 || !event.isPrimary) return;
			touch.set(event.pointerId, {
				x: event.clientX,
				y: event.clientY,
				pending: 0,
				scrolling: false,
			});
		}, true);
		screen.addEventListener('pointermove', (event) => {
			const state = touch.get(event.pointerId);
			if (!state) return;
			const dx = event.clientX - state.x;
			const dy = event.clientY - state.y;
			if (!state.scrolling) {
				if (Math.hypot(dx, dy) < slop || Math.abs(dy) < Math.abs(dx)) return;
				state.scrolling = true;
			}
			stopSelection(event);
			// scrollLines moves the buffer by whole rows. A fractional call rounds
			// away, so accumulate the finger travel until it covers a cell.
			state.pending += state.y - event.clientY;
			state.y = event.clientY;
			const lines = Math.trunc(state.pending / cellHeight());
			if (!lines) return;
			state.pending -= lines * cellHeight();
			term.scrollLines(lines);
		}, true);
		const endTouch = (event) => {
			const state = touch.get(event.pointerId);
			if (!state) return;
			touch.delete(event.pointerId);
			if (!state.scrolling) return;
			stopSelection(event);
		};
		screen.addEventListener('pointerup', endTouch, true);
		screen.addEventListener('pointercancel', endTouch, true);
	}

	function cancelSelectionCopy() {
		++selectionCopy;
		window.removeEventListener('mouseup', copyCompletedSelection);
	}

	function copyCompletedSelection(event) {
		if (event && event.button !== 0) return;
		window.removeEventListener('mouseup', copyCompletedSelection);
		copySelectionToClipboard(true);
	}

	async function copySelectionToClipboard(clearAfterCopy = false) {
		const generation = ++selectionCopy;
		if (destroyed || !isOpen()) return;
		const selection = terminal.getSelection();
		if (!selection) return;
		try {
			await writeLocalClipboardText(selection);
		} catch (err) {
			if (generation === selectionCopy && session.ready()) {
				setStatus(tt('terminalCopyManually'), true);
				console.warn('Terminal clipboard write:', err?.name);
			}
			return;
		}
		if (generation !== selectionCopy) return;
		if (clearAfterCopy) terminal.clearSelection();
		if (!session.ready()) return;
		setStatus(tt('terminalCopied'));
		copyStatusTimer = setTimeout(session.render, 900);
	}

	async function pasteClipboardToTerminal() {
		if (!session.ready()) return;
		try {
			const text = await navigator.clipboard.readText();
			if (text) terminal.paste(text);
		} catch (err) {
			if (session.ready()) setStatus('paste failed', true);
			console.warn('Terminal paste failed:', err);
		}
	}

	function handleTerminalShortcut(event) {
		const modifier = event.ctrlKey || event.metaKey;
		if (!modifier || !event.shiftKey) return;
		const key = event.key.toLowerCase();
		if (key === 'c') {
			event.preventDefault();
			event.stopPropagation();
			copySelectionToClipboard();
		} else if (key === 'v') {
			event.preventDefault();
			event.stopPropagation();
			pasteClipboardToTerminal();
		}
	}

	function handleTerminalPaste(event) {
		const text = event.clipboardData?.getData('text/plain');
		if (!text) return;
		event.preventDefault();
		event.stopPropagation();
		terminal.paste(text);
	}

	function show() {
		ensureModal();
		if (!modal) return;
		minimizeOverlayControllersExcept(controller);
		updateOverlayModalScale();
		modal.classList.remove('minimized');
		floating?.layout();
		session.connect();
		releaseOverlayInput();
		terminalBtn?.classList.add('active');
		setTimeout(() => {
			fitAndResize();
			terminal?.focus();
		}, 0);
	}

	function minimize(reason = 'manual') {
		if (reason === 'auto' && floating?.isPinned()) return;
		if (!modal) return;
		cancelSelectionCopy();
		floating?.cancel();
		modal.classList.add('minimized');
		terminalBtn?.classList.remove('active');
	}

	function toggle() {
		ensureModal();
		if (!modal) return;
		if (modal.classList.contains('minimized')) {
			show();
		} else {
			minimize();
		}
	}

	function fitAndResize() {
		resizeTimer = null;
		if (!terminal || !fitAddon || !modal || modal.classList.contains('minimized')) return;
		try {
			const dims = fitAddon.proposeDimensions();
			if (dims && dims.cols > 0 && dims.rows > 0) {
				const cols = clampNumber(dims.cols, 20, 400), rows = clampNumber(dims.rows, 5, 160);
				if (cols === dims.cols && rows === dims.rows) fitAddon.fit();
				else if (terminal.cols !== cols || terminal.rows !== rows) { terminal.resize(cols, rows); terminal.refresh(0, rows - 1); }
				session?.resize();
			}
		} catch (err) {
			console.warn('Terminal fit failed:', err);
		}
	}

	function queueResize() {
		if (!resizeTimer) resizeTimer = setTimeout(fitAndResize, 60);
	}

	function destroy() {
		if (destroyed) return;
		destroyed = true;
		cancelSelectionCopy();
		clearTimeout(copyStatusTimer);
		window.removeEventListener('blur', cancelSelectionCopy);
		clearTimeout(resizeTimer);
		session?.destroy();
		resizeObserver?.disconnect();
		floating?.destroy();
		terminal?.dispose();
		modal?.remove();
		unsubscribeTerminalLanguage();
		window.removeEventListener('storage', handleBackgroundStorage);
		window.removeEventListener('beforeunload', destroy);
		unregisterOverlayController(controller);
	}

	window.addEventListener('beforeunload', destroy);

	function isOpen() {
		return !!modal && !modal.classList.contains('minimized');
	}

	function contains(target) {
		return !!modal && modal.contains(target);
	}

	controller = registerOverlayController({ setButton, toggle, show, minimize, destroy, isOpen, contains, isPinned: () => !!floating?.isPinned() });
	return controller;
}

function createConsoleModalController(consoleEnabled) {
	installOverlayModalInputGuard();
	let modal = null;
	let frame = null;
	let consoleBtn = null;
	let destroyed = false;
	let controller = null;
	let childBridge = null;
	let pendingAction = null;
	let pendingSection = null;
	let actionOpener = null;
	let frameLoadFailed = false;
	const frameUrl = `${getBasePath()}${consoleEnabled ? 'console' : 'settings.html'}`;

	const consoleSvgSmall = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15.5a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z"/><path d="M19.4 15a1.8 1.8 0 0 0 .36 1.98l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06A1.8 1.8 0 0 0 15 19.4a1.8 1.8 0 0 0-1 .6 1.8 1.8 0 0 0-.5 1.3V21a2 2 0 1 1-4 0v-.1A1.8 1.8 0 0 0 8.5 19.4a1.8 1.8 0 0 0-1.98.36l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.8 1.8 0 0 0 4.6 15a1.8 1.8 0 0 0-.6-1 1.8 1.8 0 0 0-1.3-.5H2.6a2 2 0 1 1 0-4h.1A1.8 1.8 0 0 0 4.6 8.5a1.8 1.8 0 0 0-.36-1.98l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.8 1.8 0 0 0 9 4.6a1.8 1.8 0 0 0 1-.6 1.8 1.8 0 0 0 .5-1.3V2.6a2 2 0 1 1 4 0v.1A1.8 1.8 0 0 0 15.5 4.6a1.8 1.8 0 0 0 1.98-.36l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.8 1.8 0 0 0 19.4 9c.2.37.57.6 1 .6h.1a2 2 0 1 1 0 4h-.1a1.8 1.8 0 0 0-1 .5z"/></svg>`;

	function setButton(btn) {
		consoleBtn = btn;
	}

	function ensureModal() {
		if (destroyed) return;
		if (modal) {
			if (frameLoadFailed) {
				frameLoadFailed = false;
				frame.src = frameUrl;
			}
			return;
		}
		updateOverlayModalScale();

		modal = document.createElement('div');
		modal.className = 'web-terminal-modal web-console-modal web-settings-modal minimized';
		modal.innerHTML = `
			<div class="web-terminal-header">
				<div class="web-terminal-title">${consoleSvgSmall}<span>${tt('consoleTitle')}</span></div>
				<div class="web-terminal-actions">
					<button class="web-terminal-action" id="web-console-minimize" type="button" title="${tt('minimize')}">_</button>
				</div>
			</div>
			<div class="web-terminal-body web-console-body">
				<iframe id="settings-frame" class="web-console-frame" title="${tt('consoleFrameTitle')}"></iframe>
			</div>
		`;
		frame = modal.querySelector('.web-console-frame');
		childBridge = createConsoleShield(modal, frame);
		frame.addEventListener('load', onFrameLoad);
		setLiveText(modal.querySelector('.web-terminal-title span'), 'consoleTitle');
		setLiveTitle(modal.querySelector('#web-console-minimize'), 'minimize');
		setLiveTitle(frame, 'consoleFrameTitle');
		frame.src = frameUrl;
		document.body.appendChild(modal);
		modal.querySelector('#web-console-minimize').addEventListener('click', (e) => {
			e.stopPropagation();
			minimize();
		});
	}

	function show() {
		ensureModal();
		if (!modal) return;
		if (modal.classList.contains('app-dialog-only')) {
			if (childBridge.childState()?.locked) { childBridge.childState().focus(); return; }
			minimize();
		}
		const fromDialog = frame.hasAttribute('data-app-dialog');
		if (fromDialog) {
			frame.removeAttribute('data-app-dialog');
			frame.contentDocument?.body?.classList.remove('app-dialog-only');
		}
		if (fromDialog || (modal.classList.contains('minimized') && frame.contentDocument?.body?.dataset.section === 'settings')) {
			frame.contentDocument?.defaultView?.dispatchEvent(new Event('ivnc-console-show'));
		}
		minimizeOverlayControllersExcept(controller);
		updateOverlayModalScale();
		modal.classList.remove('minimized');
		childBridge?.syncChild();
		releaseOverlayInput();
		consoleBtn?.classList.add('active');
	}

	function minimize() {
		if (!modal) return;
		if (childBridge?.childState()?.locked) { childBridge.childState().focus(); return; }
		pendingAction = pendingSection = null;
		modal.classList.add('minimized');
		const opener = actionOpener;
		actionOpener = null;
		if (modal.classList.contains('app-dialog-only')) {
			modal.classList.remove('app-dialog-only');
			const child = childBridge?.childState();
			if (child?.id) child.dismiss(child.id);
		}
		frame.contentDocument?.defaultView?.dispatchEvent(new Event('ivnc-console-hide'));
		childBridge?.syncChild();
		consoleBtn?.classList.remove('active');
		if (typeof opener === 'function') opener();
		else if (opener?.isConnected) opener.focus({ preventScroll: true });
	}

	function toggle() {
		ensureModal();
		if (!modal) return;
		if (modal.classList.contains('minimized')) {
			show();
		} else {
			minimize();
		}
	}

	function destroy() {
		if (destroyed) return;
		destroyed = true;
		pendingAction = pendingSection = actionOpener = null;
		frame?.removeEventListener('load', onFrameLoad);
		childBridge?.destroy();
		unregisterOverlayController(controller);
		frame?.removeAttribute('src');
		modal?.remove();
		frame = null;
		modal = null;
	}

	function isOpen() {
		return !!pendingAction || (!!modal && !modal.classList.contains('minimized'));
	}

	function contains(target) {
		return !!modal && modal.contains(target);
	}

	function openAppAction(action, entry, opener, onUnavailable) {
		if (!consoleEnabled || (action !== 'add' && (!['edit', 'logs'].includes(action) || !entry?.appId))) return;
		ensureModal();
		if (!modal || childBridge.childState()?.locked) return;
		minimizeOverlayControllersExcept(controller);
		releaseOverlayInput();
		actionOpener = opener || document.activeElement;
		pendingAction = { action, id: entry?.appId, name: entry?.appName || entry?.label, onUnavailable };
		frame.setAttribute('data-app-dialog', '');
		modal.classList.add('app-dialog-only', 'minimized');
		consoleBtn?.classList.remove('active');
		deliverAppAction();
	}

	function openSection(section) {
		show();
		pendingSection = isOpen() ? section : null;
		deliverSection();
	}

	function deliverSection() {
		const open = frame?.contentDocument?.defaultView?.__ivncOpenSettingsSection;
		if (!pendingSection || !open) return;
		const section = pendingSection;
		pendingSection = null;
		open(section);
	}

	function onFrameLoad() {
		deliverSection();
		frameLoadFailed = consoleEnabled && !frame.contentDocument?.defaultView?.__ivncOpenToolbarAppAction;
		if (frameLoadFailed && pendingAction) {
			const { onUnavailable } = pendingAction;
			minimize();
			onUnavailable?.();
		} else deliverAppAction();
	}

	function deliverAppAction() {
		if (!pendingAction) return;
		const doc = frame.contentDocument;
		const open = doc?.defaultView?.__ivncOpenToolbarAppAction;
		if (!open) return;
		doc.body.classList.add('app-dialog-only');
		open(pendingAction);
		pendingAction = null;
		const child = childBridge.childState();
		if (!child?.id) { minimize(); return; }
		modal.classList.remove('minimized');
		childBridge.syncChild();
		child.focus();
	}

	function syncChild(source) {
		if (!frame || source !== frame.contentWindow) return;
		if (modal.classList.contains('app-dialog-only') && !pendingAction && !childBridge.childState()?.id) {
			minimize();
		} else childBridge.syncChild(source);
	}

	controller = registerOverlayController({ setButton, toggle, show, minimize, destroy, isOpen, contains, openAppAction, openSection,
		childState: () => childBridge?.childState(), syncChild });
	return controller;
}

function createProxyModalController() {
	installOverlayModalInputGuard();
	let modal = null;
	let frame = null;
	let proxyBtn = null;
	let destroyed = false;
	let controller = null;

	const proxySvgSmall = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a7.8 7.8 0 0 0 0-6"/><path d="M4.6 9a7.8 7.8 0 0 0 0 6"/><path d="M16.2 4.9a12 12 0 0 1 0 14.2"/><path d="M7.8 19.1a12 12 0 0 1 0-14.2"/></svg>`;

	function setButton(btn) {
		proxyBtn = btn;
	}

	function ensureModal() {
		if (destroyed) return;
		if (modal) return;
		updateOverlayModalScale();

		modal = document.createElement('div');
		modal.className = 'web-terminal-modal web-console-modal minimized';
		modal.innerHTML = `
			<div class="web-terminal-header">
				<div class="web-terminal-title">${proxySvgSmall}<span>${tt('proxyTitle')}</span></div>
				<div class="web-terminal-actions">
					<button class="web-terminal-action" id="web-proxy-minimize" type="button" title="${tt('minimize')}">_</button>
				</div>
			</div>
			<div class="web-terminal-body web-console-body">
				<iframe class="web-console-frame" title="${tt('proxyFrameTitle')}"></iframe>
			</div>
		`;
		document.body.appendChild(modal);
		frame = modal.querySelector('.web-console-frame');
		setLiveText(modal.querySelector('.web-terminal-title span'), 'proxyTitle');
		setLiveTitle(modal.querySelector('#web-proxy-minimize'), 'minimize');
		setLiveTitle(frame, 'proxyFrameTitle');
		frame.src = `${getBasePath()}proxy/`;
		modal.querySelector('#web-proxy-minimize').addEventListener('click', (e) => {
			e.stopPropagation();
			minimize();
		});
	}

	function show() {
		ensureModal();
		if (!modal) return;
		minimizeOverlayControllersExcept(controller);
		updateOverlayModalScale();
		modal.classList.remove('minimized');
		releaseOverlayInput();
		proxyBtn?.classList.add('active');
	}

	function minimize() {
		if (!modal) return;
		modal.classList.add('minimized');
		proxyBtn?.classList.remove('active');
	}

	function toggle() {
		ensureModal();
		if (!modal) return;
		if (modal.classList.contains('minimized')) {
			show();
		} else {
			minimize();
		}
	}

	function destroy() {
		if (destroyed) return;
		destroyed = true;
		unregisterOverlayController(controller);
		frame?.removeAttribute('src');
		modal?.remove();
		frame = null;
		modal = null;
	}

	function isOpen() {
		return !!modal && !modal.classList.contains('minimized');
	}

	function contains(target) {
		return !!modal && modal.contains(target);
	}

	controller = registerOverlayController({ setButton, toggle, show, minimize, destroy, isOpen, contains });
	return controller;
}

export default function webrtc() {
	// Connection page functions (must be defined before early return)
	function initConnectionPage() {
		const page = document.createElement('div');
		page.id = 'connect-page';
		page.className = 'connect-page';
		document.body.appendChild(page);
		loadConnections();
		setInterval(loadConnections, 3000);
	}

	async function loadConnections() {
		try {
			const resp = await fetch('/api/connections');
			const data = await resp.json();
			renderConnections(data.connections);
		} catch (err) {
			console.error('Failed to load connections:', err);
		}
	}

	function escapeHtml(value) {
		return String(value ?? '').replace(/[&<>"']/g, (ch) => ({
			'&': '&amp;',
			'<': '&lt;',
			'>': '&gt;',
			'"': '&quot;',
			"'": '&#39;'
		}[ch]));
	}

	function formatClientFeature(value) {
		if (value === null || value === undefined || value === '') return tt('clientFeatureUnknown');
		if (typeof value === 'boolean') return value ? 'true' : 'false';
		if (Array.isArray(value)) return value.length ? value.join(', ') : tt('clientFeatureUnknown');
		return String(value);
	}

	function renderClientFeatures(info) {
		if (!info || typeof info !== 'object') return '';
		const viewport = info.viewport ? `${info.viewport.width || 0}x${info.viewport.height || 0}` : '';
		const screen = info.screen ? `${info.screen.width || 0}x${info.screen.height || 0}` : '';
		const network = info.network ? [
			info.network.effectiveType,
			info.network.downlink ? `${info.network.downlink}Mbps` : '',
			info.network.rtt ? `${info.network.rtt}ms` : ''
		].filter(Boolean).join(' / ') : '';
		const webgl = info.webgl ? [info.webgl.vendor, info.webgl.renderer].filter(Boolean).join(' / ') : '';
		const fields = [
			[tt('clientFeatureBrowser'), info.browser],
			[tt('clientFeaturePlatform'), info.platform],
			[tt('clientFeatureLanguage'), info.languages || info.language],
			[tt('clientFeatureViewport'), viewport],
			[tt('clientFeatureScreen'), screen],
			[tt('clientFeatureDpr'), info.devicePixelRatio],
			[tt('clientFeatureCpu'), info.hardwareConcurrency],
			[tt('clientFeatureMemory'), info.deviceMemory ? `${info.deviceMemory}GB` : ''],
			[tt('clientFeatureTouch'), info.maxTouchPoints],
			[tt('clientFeatureTimezone'), info.timezone],
			[tt('clientFeatureNetwork'), network],
			[tt('clientFeatureOnline'), info.online],
			[tt('clientFeatureWebgl'), webgl]
		];
		return `
			<div class="client-features">
				<div class="client-features-title">${tt('clientFeatures')}</div>
				<div class="client-features-grid">
					${fields.map(([label, value]) => `
						<div>
							<span class="client-feature-label">${escapeHtml(label)}:</span>
							<span class="client-feature-value">${escapeHtml(formatClientFeature(value))}</span>
						</div>
					`).join('')}
				</div>
			</div>
		`;
	}

	function renderConnections(connections) {
		const page = document.getElementById('connect-page');
		if (!page) return;

		const now = Math.floor(Date.now() / 1000);
		const items = connections.map(c => {
			const duration = now - c.connected_at;
			const hours = Math.floor(duration / 3600);
			const minutes = Math.floor((duration % 3600) / 60);
			const durationText = hours > 0 ? tt('durationHM', hours, minutes) : tt('durationM', minutes);
			const connTime = new Date(c.connected_at * 1000).toLocaleString(getLang() === 'zh' ? 'zh-CN' : 'en-US');

			return `
				<div class="connection-item">
					<div class="conn-ip">${c.peer_ip}</div>
					<div class="conn-info">
						<span>${tt('connTime')}: ${connTime}</span>
						<span>${tt('connDuration')}: ${durationText}</span>
						<span>${tt('connType')}: ${c.connection_type.toUpperCase()}</span>
					</div>
					${renderClientFeatures(c.client_info)}
				</div>
			`;
		}).join('');

		page.innerHTML = `
			<div class="connect-header">
				<span class="connect-back" onclick="window.close()">←</span>
				<span>${tt('connectionMgmtTitle')}</span>
			</div>
			<div style="margin-bottom:12px;color:rgba(255,255,255,0.7);">${tt('currentConnectionsCount', connections.length)}</div>
			<div class="connection-list">${items || `<div style="color:rgba(255,255,255,0.5);">${tt('noConnections')}</div>`}</div>
		`;
	}

	// Check if this is the connection management page
	if (window.location.pathname === '/connect') {
		InitUI();
		initConnectionPage();
		return;
	}

	let appName;
	let videoBitRate = 8000;
	let videoFramerate = 60;
	let audioBitRate = 96000;
	let showStart = false;
	let videoPlaybackState = 'connecting';
	let recoveryState = null, ended = null, announcement = null, announcedLoss = false;
	const recovery = window.__ivncRecovery;
	let showDrawer = false;
	// TODO: how do we want to handle the log and debug entries
	let logEntries = [];
	let debugEntries = [];
	const toolbarFeatures = (window.__IVNC_UI_CONFIG__ && window.__IVNC_UI_CONFIG__.features) || {};
	const toolbarFeatureEnabled = (name) => toolbarFeatures[name] !== false;
	// Chrome serializes WebSocket handshakes to the same address. Give this
	// view's first signaling attempt priority, even when recovery is shared.
	let releaseSockets;
	const firstSignal = new Promise(resolve => {
		const timeout = setTimeout(resolve, 3000);
		releaseSockets = () => { clearTimeout(timeout); resolve(); };
	});
	const terminalController = createWebTerminalController(firstSignal);
	const proxyController = createProxyModalController();
	const consoleController = createConsoleModalController(toolbarFeatureEnabled('console'));
	let encoderLabel = "";
	let encoder = ""

	let connectionStat = {
		connectionStatType: "unknown",
		connectionLatency: 0,
		connectionVideoLatency: 0,
		connectionAudioLatency: 0,
		connectionAudioCodecName: "NA",
		connectionAudioBitrate: 0,
		connectionPacketsReceived: 0,
		connectionPacketsLost: 0,
		connectionBytesReceived: 0,
		connectionBytesSent: 0,
		connectionCodec: "unknown",
		connectionVideoDecoder: "unknown",
		connectionResolution: "",
		connectionFrameRate: 0,
		connectionVideoBitrate: 0,
		connectionAvailableBandwidth: 0
	};

	var videoElement = null;
	var audioElement = null;
	let appStreams = null;
	let downloads = null;

	function cleanupDownloads() {
		if (!downloads) return;
		unregisterOverlayController(downloads);
		downloads.destroy();
		downloads = null;
	}
	let mediaCapture = null;
	let cleanupCapture = () => {};
	let syncCaptureButtons = () => {};
	let toolbarController = null;
	let agentPanel = null;
	let agentCursorOverlay = null;
	let showAgentCursor = () => {};
	let agentCursorControl = null;
	let gestureController = null;
	let cleanupGestureEvents = () => {};
	let viewportController = null, fitNotice = null, appNotice = null, desktopLauncher = null, appWindows = null;
	let virtualKeyboard = null;
	let virtualKeyboardSettingsBridge = null;
	let lastVirtualTargetInput = null;
	let taskbarVisibility = null;
	let cleanupTaskbarEvents = () => {};
	let displayMode = 'fit', displayModeButton = null;
	// The desktop stays connected for application state while another view covers it.
	let mainCovered = false;
	let embeddedVisible = false;
	let embeddedPreview = !!window.__IVNC_EMBED__ && new URLSearchParams(location.search).get('preview') === '1';
	let lastTaskbarData = {};
	let serverLatency = 0;
	let scaleLocal = false;
	let debug = false;
	let playButtonElement = null;
	let statusDisplayElement = null;
	let resizeTimer = null;
	let lastSentResolution = null;
	window.isManualResolutionMode = false;
	window.fps = 0;

	var videoConnected = "";
	var audioConnected = "";
	var statWatchEnabled = false;
	var statsLoopId = null;
	var metricsLoopId = null;
	var webrtc = null;
	var input = null;
	let startupInput;
	let useCssScaling = true;
	let networkQualityBadge = null;
	let networkQualityLevel = 'unknown';
	let networkQualityMetrics = null;
	let networkQualityPendingLevel = null;
	let networkQualityPendingCount = 0;
	let networkQualityFailures = 0;
	let networkQualitySamples = [];
	let networkQualityStartedAt = 0;


	// Set storage key based on URL; app views share one key instead of one per view token.
	const urlForKey = window.__IVNC_APP_VIEW__ ? `${window.location.origin}/app-view/` : window.location.href.split('#')[0];
	const storageAppName = urlForKey.replace(/[^a-zA-Z0-9.-_]/g, '_');
	const _urlParams = new URLSearchParams(window.location.search);

	const getIntParam = (key, default_value) => {
		const prefixedKey = `${storageAppName}_${key}`;
		const value = window.localStorage.getItem(prefixedKey);
		return (value === null || value === undefined) ? default_value : parseInt(value);
	};
	const setIntParam = (key, value) => {
		const prefixedKey = `${storageAppName}_${key}`;
		if (value === null || value === undefined) {
				window.localStorage.removeItem(prefixedKey);
		} else {
				window.localStorage.setItem(prefixedKey, value.toString());
		}
	};
	const getBoolParam = (key, default_value) => {
		if (_urlParams.has(key)) {
			return _urlParams.get(key).toLowerCase() === 'true';
		}
		const prefixedKey = `${storageAppName}_${key}`;
		const v = window.localStorage.getItem(prefixedKey);
		if (v === null) {
				return default_value;
		}
		return v.toString().toLowerCase() === 'true';
	};
	const setBoolParam = (key, value) => {
		const prefixedKey = `${storageAppName}_${key}`;
		if (value === null || value === undefined) {
				window.localStorage.removeItem(prefixedKey);
		} else {
				window.localStorage.setItem(prefixedKey, value.toString());
		}
	};
	const getStringParam = (key, default_value) => {
		const prefixedKey = `${storageAppName}_${key}`;
		const value = window.localStorage.getItem(prefixedKey);
		return (value === null || value === undefined) ? default_value : value;
	};
	const setStringParam = (key, value) => {
		const prefixedKey = `${storageAppName}_${key}`;
		if (value === null || value === undefined) {
				window.localStorage.removeItem(prefixedKey);
		} else {
				window.localStorage.setItem(prefixedKey, value.toString());
		}
	};

	function formatNetworkMetric(value, suffix, digits = 0) {
		if (value === null || value === undefined || !Number.isFinite(Number(value))) return 'NA';
		return `${Number(value).toFixed(digits)}${suffix}`;
	}

	function renderNetworkQualityBadge() {
		if (!networkQualityBadge) return;
		const local = recoveryState || ended || ['connection-error', 'unsupported'].includes(videoPlaybackState) ?
			{ level: 'offline', recovery: recoveryState } :
			{ level: networkQualityLevel, metrics: networkQualityMetrics };
		if (window.__IVNC_EMBED__ && webrtc) {
			webrtc.networkQuality = local;
			return;
		}
		const { level, metrics, recovery: loss } = appStreams?.activeNetwork() ?? local;
		if (announcement && announcedLoss !== !!loss) {
			announcedLoss = !!loss;
			if (loss) virtualKeyboard?.cancelComposition();
			announcement.textContent = loss ? tt(loss) : level === 'offline' ? '' : tt('restored');
		}
		const key = {
			good: 'networkQualityGood',
			fair: 'networkQualityFair',
			poor: 'networkQualityPoor',
			offline: 'networkQualityOffline',
			unknown: 'networkQualityUnknown'
		}[level] || 'networkQualityUnknown';
		networkQualityBadge.className = `taskbar-network-quality ${level}`;
		networkQualityBadge.textContent = tt(key);
		if (metrics) {
			networkQualityBadge.title = tt(
				'networkQualityTooltip',
				formatNetworkMetric(metrics.rttMs, 'ms'),
				formatNetworkMetric(metrics.lossRatePct, '%', 1),
				formatNetworkMetric(metrics.fps, ''),
				formatNetworkMetric(metrics.bitrateMbps, 'Mbps', 2),
				formatNetworkMetric(metrics.jitterMs, 'ms'),
				metrics.connectionType || 'NA'
			);
			if (Number.isFinite(metrics.network?.delay_ms)) {
				networkQualityBadge.title += '\n' + tt('networkPictureDelay', formatNetworkMetric(metrics.network.delay_ms, 'ms'));
			}
			if (metrics.network?.reduced) networkQualityBadge.title += '\n' + tt('networkReduced');
		} else {
			networkQualityBadge.title = tt(key);
		}
		networkQualityBadge.setAttribute('aria-label', `${tt(key)}: ${networkQualityBadge.title}`);
	}

	function setNetworkQuality(level, metrics = null) {
		networkQualityLevel = level || 'unknown';
		networkQualityMetrics = metrics;
		renderNetworkQualityBadge();
	}

	function resetNetworkQuality(level = 'unknown') {
		networkQualityPendingLevel = null;
		networkQualityPendingCount = 0;
		networkQualityFailures = 0;
		networkQualitySamples = [];
		networkQualityStartedAt = 0;
		setNetworkQuality(level, null);
	}

	function classifyNetworkSample(metrics) {
		const rttMs = Math.max(Number(metrics.rttMs) || 0, Number(metrics.network?.delay_ms) || 0);
		const lossRatePct = Number(metrics.lossRatePct) || 0;
		const jitterMs = Number(metrics.jitterMs) || 0;
		if (rttMs >= 300 || lossRatePct >= 5 || (rttMs >= 200 && lossRatePct >= 3)) return 'poor';
		if (rttMs >= 120 || lossRatePct >= 1 || (rttMs >= 100 && jitterMs >= 150)) return 'fair';
		return 'good';
	}

	function applyNetworkQualitySample(metrics) {
		networkQualityFailures = 0;
		if (!networkQualityStartedAt) networkQualityStartedAt = Date.now();
		networkQualitySamples.push({
			at: Date.now(),
			received: Math.max(Number(metrics.deltaPacketsReceived) || 0, 0),
			lost: Math.max(Number(metrics.deltaPacketsLost) || 0, 0)
		});
		const cutoff = Date.now() - 6000;
		networkQualitySamples = networkQualitySamples.filter((sample) => sample.at >= cutoff);
		const packets = networkQualitySamples.reduce((acc, sample) => {
			acc.received += sample.received;
			acc.lost += sample.lost;
			return acc;
		}, { received: 0, lost: 0 });
		const totalPackets = packets.received + packets.lost;
		const windowLossRatePct = totalPackets > 0 ? (packets.lost / totalPackets) * 100 : 0;
		const smoothedMetrics = {
			...metrics,
			lossRatePct: windowLossRatePct
		};

		if (Date.now() - networkQualityStartedAt < 3000) {
			setNetworkQuality('unknown', smoothedMetrics);
			return;
		}

		const nextLevel = classifyNetworkSample(smoothedMetrics);
		const rank = { unknown: 0, good: 1, fair: 2, poor: 3, offline: 4 };
		const currentRank = rank[networkQualityLevel] ?? 0;
		const nextRank = rank[nextLevel] ?? 0;

		if (networkQualityLevel === 'unknown') {
			networkQualityPendingLevel = null;
			networkQualityPendingCount = 0;
			setNetworkQuality(nextLevel, smoothedMetrics);
			return;
		}

		if (nextLevel === networkQualityLevel) {
			networkQualityPendingLevel = null;
			networkQualityPendingCount = 0;
			setNetworkQuality(nextLevel, smoothedMetrics);
			return;
		}

		if (nextRank > currentRank) {
			if (networkQualityPendingLevel === nextLevel) {
				networkQualityPendingCount += 1;
			} else {
				networkQualityPendingLevel = nextLevel;
				networkQualityPendingCount = 1;
			}
			if (networkQualityPendingCount >= 2) {
				networkQualityPendingLevel = null;
				networkQualityPendingCount = 0;
				setNetworkQuality(nextLevel, smoothedMetrics);
			} else {
				networkQualityMetrics = smoothedMetrics;
				renderNetworkQualityBadge();
			}
			return;
		}

		if (nextRank < currentRank) {
			if (networkQualityPendingLevel === nextLevel) {
				networkQualityPendingCount += 1;
			} else {
				networkQualityPendingLevel = nextLevel;
				networkQualityPendingCount = 1;
			}
			if (networkQualityPendingCount >= 3) {
				networkQualityPendingLevel = null;
				networkQualityPendingCount = 0;
				setNetworkQuality(nextLevel, smoothedMetrics);
			} else {
				networkQualityMetrics = smoothedMetrics;
				renderNetworkQualityBadge();
			}
		}
	}

	function markNetworkQualitySampleFailed() {
		networkQualityFailures += 1;
		if (networkQualityFailures >= 3) {
			resetNetworkQuality('unknown');
		}
	}

	onLangChange(renderNetworkQualityBadge);

	// Function to add timestamp to logs.
	var applyTimestamp = (msg) => {
		var now = new Date();
		var ts = now.getHours() + ":" + now.getMinutes() + ":" + now.getSeconds();
		return "[" + ts + "]" + " " + msg;
	}

	function getWebglClientInfo() {
		try {
			const canvas = document.createElement('canvas');
			const gl = canvas.getContext('webgl') || canvas.getContext('experimental-webgl');
			if (!gl) return null;
			const debugInfo = gl.getExtension('WEBGL_debug_renderer_info');
			return {
				vendor: debugInfo ? gl.getParameter(debugInfo.UNMASKED_VENDOR_WEBGL) : gl.getParameter(gl.VENDOR),
				renderer: debugInfo ? gl.getParameter(debugInfo.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER)
			};
		} catch (_) {
			return null;
		}
	}

	async function collectClientBrowserFeatures() {
		const connection = navigator.connection || navigator.mozConnection || navigator.webkitConnection;
		let browser = navigator.userAgent;
		let uaHighEntropy = null;
		if (navigator.userAgentData) {
			const brands = (navigator.userAgentData.brands || []).map((brand) => `${brand.brand} ${brand.version}`).join(', ');
			browser = brands || browser;
			try {
				uaHighEntropy = await navigator.userAgentData.getHighEntropyValues(['architecture', 'bitness', 'model', 'platformVersion', 'uaFullVersion']);
			} catch (_) {
				uaHighEntropy = null;
			}
		}
		return {
			browser: String(browser || '').slice(0, 240),
			userAgent: String(navigator.userAgent || '').slice(0, 360),
			platform: navigator.userAgentData?.platform || navigator.platform || '',
			language: navigator.language || '',
			languages: Array.isArray(navigator.languages) ? navigator.languages.slice(0, 6) : [],
			timezone: Intl.DateTimeFormat().resolvedOptions().timeZone || '',
			online: navigator.onLine,
			cookieEnabled: navigator.cookieEnabled,
			hardwareConcurrency: navigator.hardwareConcurrency || null,
			deviceMemory: navigator.deviceMemory || null,
			maxTouchPoints: navigator.maxTouchPoints || 0,
			devicePixelRatio: window.devicePixelRatio || 1,
			viewport: {
				width: window.innerWidth,
				height: window.innerHeight
			},
			screen: {
				width: window.screen?.width || 0,
				height: window.screen?.height || 0,
				availWidth: window.screen?.availWidth || 0,
				availHeight: window.screen?.availHeight || 0,
				colorDepth: window.screen?.colorDepth || 0
			},
			network: connection ? {
				effectiveType: connection.effectiveType || '',
				downlink: connection.downlink || null,
				rtt: connection.rtt || null,
				saveData: Boolean(connection.saveData)
			} : null,
			webgl: getWebglClientInfo(),
			uaHighEntropy
		};
	}

	async function sendClientBrowserFeatures() {
		if (!webrtc || !webrtc._send_channel || webrtc._send_channel.readyState !== 'open') return;
		try {
			const features = await collectClientBrowserFeatures();
			webrtc.sendDataChannelMessage(`_client_info,${JSON.stringify(features)}`);
		} catch (err) {
			console.warn("Failed to send client browser features:", err);
		}
	}

	let clientActivityLoopId = null;
	let lastClientActivityInputAt = 0;

	function sendClientActivity(event = 'heartbeat', input = false) {
		if (!webrtc || !webrtc._send_channel || webrtc._send_channel.readyState !== 'open') return;
		const visible = !document.hidden && (window.__IVNC_EMBED__ ? embeddedVisible : !mainCovered);
		const payload = {
			event,
			visible,
			focused: visible && !embeddedPreview && document.hasFocus(),
			preview: embeddedPreview,
			input: !!input && visible && !embeddedPreview && window.__ivncViewActive !== false,
			ts: Date.now(),
		};
		if (input) {
			lastClientActivityInputAt = payload.ts;
		}
		try {
			webrtc.sendDataChannelMessage(`_client_activity,${JSON.stringify(payload)}`);
		} catch (err) {
			console.warn("Failed to send client activity:", err);
		}
	}

	function sendClientInputActivity(event = 'input') {
		const now = Date.now();
		if (now - lastClientActivityInputAt < 1000) return;
		sendClientActivity(event, true);
	}

	function startClientActivityReporting() {
		sendClientActivity('open');
		if (clientActivityLoopId) {
			clearInterval(clientActivityLoopId);
		}
		clientActivityLoopId = setInterval(() => {
			sendClientActivity('heartbeat');
		}, 10000);
	}

	function stopClientActivityReporting() {
		if (clientActivityLoopId) {
			clearInterval(clientActivityLoopId);
			clientActivityLoopId = null;
		}
	}

	window.addEventListener('focus', () => sendClientActivity('focus'));
	window.addEventListener('blur', () => sendClientActivity('blur'));
	window.addEventListener('beforeunload', () => sendClientActivity('beforeunload'));
	document.addEventListener('visibilitychange', () => sendClientActivity('visibilitychange'));
	['pointerdown', 'keydown', 'wheel', 'touchstart'].forEach((eventName) => {
		window.addEventListener(eventName, () => sendClientInputActivity(eventName), {
			capture: true,
			passive: true,
		});
	});

	const roundDownToEven = (num) => {
		return Math.floor(num / 2) * 2;
	};

	function playStream() {
		showStart = false;
		if (playButtonElement) playButtonElement.classList.add('hidden');
		if (['no-data', 'decode-error', 'connection-error', 'unsupported'].includes(videoPlaybackState)) webrtc.recovery.retry();
		else webrtc.playStream();
		webrtc.unmuteAudio();
	}

	const playing = () => videoPlaybackState === 'playing' && !recoveryState && !ended && !recovery.offline
		&& (!videoConnected || videoConnected === 'connected');

	function updateStatusDisplay() {
		desktopLauncher?.update();
		appWindows?.update();
        syncDisplayModeButton();
		const key = ended || recoveryState || { connecting: 'videoConnecting', waiting: 'videoWaiting', blocked: 'videoBlocked',
			'no-data': 'videoNoData', 'decode-error': 'videoDecodeError', 'playback-error': 'videoPlaybackError',
			'connection-error': 'videoConnectionError', unsupported: 'videoUnsupported' }[videoPlaybackState];
		if (statusDisplayElement) {
			const message = key ? tt(key) : '';
			if (message !== statusDisplayElement.textContent) statusDisplayElement.textContent = message;
			statusDisplayElement.classList.toggle('recovering', !!recoveryState);
			statusDisplayElement.classList.toggle('hidden', mainCovered || !message || (!!ended && window.__IVNC_EMBED__));
		}
		if (playButtonElement) {
			playButtonElement.classList.toggle('hidden', mainCovered || !!recoveryState || !!ended || !showStart);
			playButtonElement.textContent = tt(videoPlaybackState === 'blocked' ? 'videoPlay' : 'videoRetry');
		}
	}
	const stopPlaybackLanguageUpdates = onLangChange(updateStatusDisplay);
	const stopDisplayModeLanguageUpdates = onLangChange(syncDisplayModeButton);

	function updateVideoImageRendering() {
        if (!videoElement?.videoWidth) return;
        const rect = videoElement.getBoundingClientRect();
        const dpr = window.devicePixelRatio || 1;
        const sx = rect.width * dpr / videoElement.videoWidth;
        const sy = rect.height * dpr / videoElement.videoHeight;
        const integer = value => value >= 1 && Math.abs(value - Math.round(value)) < 0.01;
        videoElement.style.imageRendering = Math.abs(sx - sy) < 0.01 && integer(sx) && integer(sy) ? 'pixelated' : 'auto';
    }

	function sanitizeAndStoreSettings(serverSettings) {
		console.log("Sanitizing and storing settings based on server payload.");
		const changes = {};

		for (const key in serverSettings) {
            if (["is_manual_resolution_mode", "manual_width", "manual_height"].includes(key)) continue;
			if (!serverSettings.hasOwnProperty(key)) continue;
			const setting = serverSettings[key];
			let sanitizedValue;
			if (setting.min !== undefined && setting.max !== undefined) {
				const clientValue = getIntParam(key, setting.default);
				if (clientValue < setting.min || clientValue > setting.max) {
					sanitizedValue = setting.default;
					console.log(`Sanitizing '${key}': value ${clientValue} is out of range [${setting.min}-${setting.max}]. Resetting to default ${sanitizedValue}.`);
					changes[key] = sanitizedValue;
				} else {
					sanitizedValue = clientValue;
				}
				window[key] = sanitizedValue;
				setIntParam(key, sanitizedValue);
			}
			else if (setting.allowed !== undefined) {
				const isNumericEnum = !isNaN(parseFloat(setting.allowed[0]));
				let clientValueStr;

				if (isNumericEnum) {
					clientValueStr = getIntParam(key, parseInt(setting.value, 10)).toString();
				} else {
					clientValueStr = getStringParam(key, setting.value);
				}

				if (!setting.allowed.includes(clientValueStr)) {
					sanitizedValue = setting.value;
					console.log(`Sanitizing '${key}': value "${clientValueStr}" is not in allowed list [${setting.allowed.join(', ')}]. Resetting to default "${sanitizedValue}".`);
					changes[key] = sanitizedValue;
				} else {
					sanitizedValue = clientValueStr;
				}

				if (isNumericEnum) {
					const numericValue = parseInt(sanitizedValue, 10);
					window[key] = numericValue;
					setIntParam(key, numericValue);
				} else {
					window[key] = sanitizedValue;
					setStringParam(key, sanitizedValue);
				}
			}
			else if (typeof setting.value === 'boolean') {
				const serverValue = setting.value;
				const isLocked = !!setting.locked;
				if (isLocked) {
					const clientValue = getBoolParam(key, !serverValue);
				if (clientValue !== serverValue) {
					console.log(`Sanitizing '${key}': setting is locked by server. Client value ${clientValue} is being overwritten with ${serverValue}.`);
					changes[key] = serverValue;
				}
				window[key] = serverValue;
				setBoolParam(key, serverValue);
				} else {
					const prefixedKey = `${storageAppName}_${key}`;
					const wasUnset = window.localStorage.getItem(prefixedKey) === null;
					const clientValue = getBoolParam(key, serverValue);
					if (wasUnset) {
						console.log(`Initializing unlocked setting '${key}' for the first time with server default: ${serverValue}. Flagging as a change.`);
						changes[key] = serverValue;
					}
					window[key] = clientValue;
					setBoolParam(key, clientValue);
				}
			}
		}
		return changes;
	}

	function sendClientPersistedSettings() {
		const settingsPrefix = `${storageAppName}_`;
		const settingsToSend = {};
		const dpr = useCssScaling ? 1 : (window.devicePixelRatio || 1);

		const knownSettings = [
			'framerate', 'encoder_rtc',
			'audio_bitrate', 'video_bitrate', 'scaling_dpi'
		];
		const integerSettingKeys = [
			'framerate', 'audio_bitrate', 'scaling_dpi', 'video_bitrate'
		];

		for (const key in localStorage) {
			if (Object.hasOwnProperty.call(localStorage, key) && key.startsWith(settingsPrefix)) {
				const unprefixedKey = key.substring(settingsPrefix.length);;
				const baseKey = unprefixedKey;
				if (knownSettings.includes(baseKey)) {
					let value = localStorage.getItem(key);
					if (integerSettingKeys.includes(baseKey)) {
						value = parseInt(value, 10);
						if (isNaN(value)) continue;
					}
					settingsToSend[baseKey] = value;
				}
			}
		}

		try {
			const settingsJson = JSON.stringify(settingsToSend);
			webrtc.sendDataChannelMessage(`SETTINGS,${settingsJson}`);
		
			console.log('Sent initial settings to server:', settingsToSend);
		} catch (e) {
			console.error('Error constructing or sending initial settings:', e);
		}
	}

    function setDisplayMode(value, persist = true) {
        const normalized = normalizeDisplayMode(value);
        if (!normalized) return;
        displayMode = normalized;
        scaleLocal = displayMode === 'fit';
        window.isManualResolutionMode = false; // fit/fill both use the complete work area.
        viewportController?.mode(displayMode);
        // Embedded tabs inherit the desktop's mode, not a standalone app
        // viewer's stored preference. Parent commands never overwrite it.
        if (persist && !window.__IVNC_EMBED__) setStringParam('display_mode', displayMode);
        syncDisplayModeButton();
        appStreams?.syncDisplayMode();
    }

    function syncDisplayModeButton() {
        if (!displayModeButton) return;
        const english = getLang() === 'en';
        const current = english ? (displayMode === 'fit' ? 'Fit window' : 'Fill window') : (displayMode === 'fit' ? '适应窗口' : '铺满窗口');
        const next = english ? (displayMode === 'fit' ? 'Fill window' : 'Fit window') : (displayMode === 'fit' ? '铺满窗口' : '适应窗口');
        displayModeButton.title = english ? `Current: ${current}; switch to ${next}` : `当前：${current}；点击切换为${next}`;
        displayModeButton.setAttribute('aria-label', displayModeButton.title);
        const label = displayModeButton.querySelector('.toolbar-tool-label');
        displayModeButton.dataset.toolLabel = current;
        if (label) label.textContent = current;
        displayModeButton.classList.toggle('active', displayMode === 'fill');
        displayModeButton.setAttribute('aria-pressed', String(displayMode === 'fill'));
    }

    function isConsoleFrameSource(event) {
        return [...document.querySelectorAll('iframe.web-console-frame')].some(frame => frame.contentWindow === event.source);
    }

    function isDisplayModeSource(event) {
        if (window.__IVNC_EMBED__) return event.source === window.parent;
        if (event.source === window || (window.parent !== window && event.source === window.parent)) return true;
        return isConsoleFrameSource(event);
    }

    function reportViewport() {
        if (!input || webrtc?._send_channel?.readyState !== 'open') return;
        const [width, height] = input.getWindowResolution();
        if (width < 1 || height < 1) return;
        const report = JSON.stringify({ width, height, dpr: window.devicePixelRatio || 1, mode: displayMode });
        if (report === lastSentResolution) return;
        webrtc.sendDataChannelMessage(`_viewport,${report}`);
        lastSentResolution = report;
    }
    function resizeStart() {
        clearTimeout(resizeTimer);
        resizeTimer = setTimeout(reportViewport, 150);
    }
    function loadLastSessionSettings() { setDisplayMode(displayMode, false); reportViewport(); }

	// callback invoked when "message" event is triggerd
	function handleMessage(event) {
		if (event.origin !== window.location.origin) return;
		let message = event.data;
		if (!message) return;
		if (['setDisplayMode', 'setScaleLocally', 'resetResolutionToWindow', 'setManualResolution'].includes(message.type)
            && !isDisplayModeSource(event)) return;
        if (['ivnc-vkbd-settings-request', 'ivnc-vkbd-setting'].includes(message.type) && !isConsoleFrameSource(event)) return;
		switch(message.type) {
            case "showVirtualKeyboard":
                // Compatibility only: the visible toolbar calls synchronously.
                // Safari can still reject focus delivered via an async message.
                if (navigator.userActivation?.isActive) {
                    if (!appStreams?.toggleIme(true)) input?.toggleImeMode(true);
                }
                break;
            case "ivnc-vkbd-settings-request":
                virtualKeyboardSettingsBridge?.send(event.source);
                break;
            case "ivnc-vkbd-setting":
                virtualKeyboardSettingsBridge?.apply(message.key, message.value);
                break;
            case "setDisplayMode":
                setDisplayMode(message.value);
                break;
            case "setScaleLocally":
                if (typeof message.value === 'boolean') {
                    scaleLocal = message.value;
                    setDisplayMode(scaleLocal ? 'fit' : 'fill');
                }
                break;
            case "resetResolutionToWindow":
                setDisplayMode('fit');
                break;
            case "setManualResolution":
                // Older dashboards can still select fit/fill locally, but
                // only the authenticated console can change desktop dimensions.
                setDisplayMode(scaleLocal ? 'fit' : 'fill');
                break;
			case "setUseCssScaling":
				console.warn("Skipping cssScaling since hidpi needs to be implemented")
				break;
			case "clipboardUpdateFromUI":
				console.log("Received clipboard from UI, sending it to server");
				webrtc.sendDataChannelMessage(`cw,${stringToBase64(message.text)}`, true);
				break;
			case "settings":
				console.log("Received settings msg from dashboard:", message.settings);
				handleSettingsMessage(message.settings);
				break;
			case "command":
				if (message.value !== null && message.value !== undefined) {
					const commandString = message.value;
					console.log(`Received 'command' message with value: "${commandString}"`);
					webrtc.sendDataChannelMessage(`cmd,${commandString}`, true);
				} else {
					console.warn(`Received invalid command from dashboard: ${message.value}`)
				}
				break;
		}
	}

	function handleSettingsMessage(settings) {
		if (settings.video_bitrate !== undefined) {
			videoBitRate = parseInt(settings.video_bitrate);
			webrtc.sendDataChannelMessage(`vb,${videoBitRate}`);
			setIntParam('video_bitrate', videoBitRate);
		}
		if (settings.framerate !== undefined) {
			videoFramerate = parseInt(settings.framerate);
			webrtc.sendDataChannelMessage(`_arg_fps,${videoFramerate}`);
			setIntParam('framerate', videoFramerate);
		}
		if (settings.audio_bitrate !== undefined) {
			audioBitRate = parseInt(settings.audio_bitrate);
			webrtc.sendDataChannelMessage(`ab,${audioBitRate}`);
			setIntParam('audio_bitrate', audioBitRate);
		}
		if (settings.encoder !== undefined) {
			console.log("Received encoder setting from dashboard:", settings.encoder);
			encoder = settings.encoder;
			console.warn("Changing of encoder on the fly is not yet supported");
			// setIntParam('encoder_rtc', encoder);
		}
		if (settings.SCALING_DPI !== undefined) {
			const dpi = parseInt(settings.SCALING_DPI, 10);
			webrtc.sendDataChannelMessage(`s,${dpi}`)
		}
	}

	function handleRequestFileUpload() {
		const hiddenInput = document.getElementById('globalFileInput');
		if (!hiddenInput) {
			console.error("Global file input not found!");
			return;
		}
		console.log("Triggering click on hidden file input.");
		hiddenInput.click();
	}

	async function handleFileInputChange(event) {
		const files = Array.from(event.target.files || []);
		event.target.value = null;
		if (files.length === 0 || embeddedPreview || appStreams?.isPreviewing()) return;
		// Files picked while a stream tab is active go to that application.
		if (appStreams && appStreams.upload(files)) return;
		await uploads.upload(files);
	}

	const uploads = createFileUploads({
		channel: () => webrtc?._send_channel,
		acknowledged: window.__IVNC_UPLOAD_ACK__,
		stalled: () => webrtc.recovery.retry(),
		notify(payload) {
			if (payload.reason) payload.message = tt('uploadReason', payload.reason);
			showUploadStatus(payload);
			window.postMessage({ type: 'fileUpload', payload }, window.location.origin);
		},
	});

	function cleanupUploads() {
		uploads.destroy();
		clearTimeout(uploadToastTimer);
		currentUploadToast?.remove();
	}

	// Keep a failed file visible when the next file starts immediately.
	let currentUploadToast, uploadToastTimer, lastUploadError;
	function showUploadStatus({ status, fileName, fileSize, progress, message }) {
		if (status === 'paused' || status === 'resumed') {
			const title = currentUploadToast?.querySelector('.upload-toast-title');
			if (title) title.textContent = tt(status === 'paused' ? 'uploadPaused' : 'uploadFileTitle');
			return;
		}
		if (status === 'progress') {
			const bar = currentUploadToast?.querySelector('.upload-toast-progress-bar');
			if (bar) {
				bar.style.width = progress + '%';
				currentUploadToast.querySelector('.upload-toast-percent').textContent = progress + '%';
			}
			return;
		}
		clearTimeout(uploadToastTimer);
		currentUploadToast?.remove();
		if (status === 'cancelled') return;
		const toast = document.createElement('div');
		currentUploadToast = toast;
		toast.className = 'upload-toast';
		toast.innerHTML = `
			<div class="upload-toast-header">
				<div class="upload-toast-title"></div>
				<button class="upload-toast-close">×</button>
			</div>
			<div class="upload-toast-filename"></div>
		`;
		const close = toast.querySelector('.upload-toast-close');
		close.setAttribute('aria-label', tt(status === 'start' ? 'uploadCancel' : 'uploadClose'));
		close.onclick = () => {
			if (status === 'start' && toast === currentUploadToast) uploads.cancel();
			toast.remove();
			lastUploadError = null;
		};
		const title = toast.querySelector('.upload-toast-title');
		title.textContent = tt('uploadFileTitle');
		toast.querySelector('.upload-toast-filename').textContent = fileName;
		if (status === 'start') {
			toast.insertAdjacentHTML('beforeend', `
				<div class="upload-toast-progress">
					<div class="upload-toast-progress-bar" style="width: 0%"></div>
				</div>
				<div class="upload-toast-info">
					<span class="upload-toast-percent">${window.__IVNC_UPLOAD_ACK__ ? '0%' : '…'}</span>
					<span class="upload-toast-size">${formatFileSize(fileSize)}</span>
				</div>
			`);
		} else if (status === 'end') {
			toast.classList.add('success');
			title.textContent = tt('uploadSuccess');
			const saved = document.createElement('div');
			saved.className = 'upload-toast-path';
			saved.textContent = tt('uploadSaved');
			toast.appendChild(saved);
		} else if (status === 'error') {
			toast.classList.add('error');
			title.textContent = tt('uploadFailed');
			lastUploadError = { text: fileName + ' – ' + message, until: Date.now() + 8000 };
		} else if (status === 'unconfirmed') {
			title.textContent = tt('uploadUnconfirmed');
		}
		if (lastUploadError?.until > Date.now()) {
			const error = document.createElement('div');
			error.className = 'upload-toast-error';
			error.textContent = status === 'error' ? message : lastUploadError.text;
			toast.appendChild(error);
		}
		document.body.appendChild(toast);
		if (status !== 'start') uploadToastTimer = setTimeout(() => toast.remove(), status === 'error' ? 8000 : 5000);
	}

	function formatFileSize(bytes) {
		if (bytes === 0) return '0 B';
		const k = 1024;
		const sizes = ['B', 'KB', 'MB', 'GB'];
		const i = Math.min(sizes.length - 1, Math.floor(Math.log(bytes) / Math.log(k)));
		return Math.round(bytes / Math.pow(k, i) * 100) / 100 + ' ' + sizes[i];
	}

	function handleDragOver(ev) {
		ev.preventDefault();
		ev.dataTransfer.dropEffect = 'copy';
	}

	function handleDrop(ev) {
		ev.preventDefault();
		ev.stopPropagation();
		if (window.__ivncViewActive === false || appStreams?.coversDesktop() || embeddedPreview) return;
		// Capture every item before the browser clears the drag data store.
		const entries = [];
		for (const item of Array.from(ev.dataTransfer.items || [])) {
			if (item.kind !== 'file') continue;
			const entry = item.webkitGetAsEntry?.() || item.getAsEntry?.() || item.getAsFile?.();
			if (entry) entries.push(entry);
		}
		uploads.upload(entries.length ? entries : Array.from(ev.dataTransfer.files));
	}

	// TODO: How do we want to render rudimentary metrics?
		function enableStatWatch() {
			// Clear any previous stats loop to prevent timer leaks on reconnect
			if (statsLoopId) {
				clearInterval(statsLoopId);
				statsLoopId = null;
			}
			// Start watching stats
			var videoBytesReceivedStart = 0;
			var audioBytesReceivedStart = 0;
			var previousVideoJitterBufferDelay = 0.0;
			var previousVideoJitterBufferEmittedCount = 0;
			var previousAudioJitterBufferDelay = 0.0;
			var previousAudioJitterBufferEmittedCount = 0;
			var previousPacketsReceived = null;
			var previousPacketsLost = null;
			var previousNetworkVideoBytesReceived = null;
			var statsStart = new Date().getTime() / 1000;
			statsLoopId = setInterval(async () => {
				const peer = webrtc?.peerConnection;
				if (!peer || recoveryState || document.hidden) return;
				const lastSessionCount = recovery.sessions;
				webrtc.getConnectionStats().then((stats) => {
					if (peer !== webrtc?.peerConnection || recoveryState) return;
					statWatchEnabled = true;
					var now = new Date().getTime() / 1000;
					const intervalSeconds = Math.max(now - statsStart, 0.001);
					connectionStat = {};

				// Connection latency in milliseconds
				const rtt = (stats.general.currentRoundTripTime !== null) ? (stats.general.currentRoundTripTime * 1000.0) : (serverLatency)

				// Connection stats
				connectionStat.connectionPacketsReceived = stats.general.packetsReceived;
				connectionStat.connectionPacketsLost = stats.general.packetsLost;
				connectionStat.connectionStatType = stats.general.connectionType

				var connEl = document.getElementById('conn-indicator');
					if (connEl) {
						if (lastSessionCount && lastSessionCount > 0) {
							connEl.textContent = String(lastSessionCount);
							connEl.style.display = 'block';
							connEl.style.color = '#4caf50';
							setLiveTitle(connEl, 'connectionsCount', lastSessionCount);
						} else {
							connEl.style.display = 'none';
						}
					}

				connectionStat.connectionBytesReceived = (stats.general.bytesReceived * 1e-6).toFixed(2) + " MBytes";
				connectionStat.connectionBytesSent = (stats.general.bytesSent * 1e-6).toFixed(2) + " MBytes";
				connectionStat.connectionAvailableBandwidth = (parseInt(stats.general.availableReceiveBandwidth) / 1e+6).toFixed(2) + " mbps";

				// Video stats
				connectionStat.connectionCodec = stats.video.codecName;
				connectionStat.connectionVideoDecoder = stats.video.decoder;
				connectionStat.connectionResolution = stats.video.frameWidth + "x" + stats.video.frameHeight;
				connectionStat.connectionFrameRate = stats.video.framesPerSecond;
				connectionStat.connectionVideoBitrate = (((stats.video.bytesReceived - videoBytesReceivedStart) / intervalSeconds) * 8 / 1e+6).toFixed(2);
				videoBytesReceivedStart = stats.video.bytesReceived;

				// Audio stats
				connectionStat.connectionAudioCodecName = stats.audio.codecName;
				connectionStat.connectionAudioBitrate = (((stats.audio.bytesReceived - audioBytesReceivedStart) / intervalSeconds) * 8 / 1e+3).toFixed(2);
				audioBytesReceivedStart = stats.audio.bytesReceived;

				// Latency stats
				const videoJitterCountDelta = stats.video.jitterBufferEmittedCount - previousVideoJitterBufferEmittedCount;
				const videoJitterMs = videoJitterCountDelta > 0 ? (1000.0 * (stats.video.jitterBufferDelay - previousVideoJitterBufferDelay) / videoJitterCountDelta) : 0;
				connectionStat.connectionVideoLatency = parseInt(Math.round(rtt + (videoJitterMs || 0)));
				previousVideoJitterBufferDelay = stats.video.jitterBufferDelay;
				previousVideoJitterBufferEmittedCount = stats.video.jitterBufferEmittedCount;
				connectionStat.connectionAudioLatency = parseInt(Math.round(rtt + (1000.0 * (stats.audio.jitterBufferDelay - previousAudioJitterBufferDelay) / (stats.audio.jitterBufferEmittedCount - previousAudioJitterBufferEmittedCount) || 0)));
				previousAudioJitterBufferDelay = stats.audio.jitterBufferDelay;
				previousAudioJitterBufferEmittedCount = stats.audio.jitterBufferEmittedCount;

				const deltaPacketsReceived = previousPacketsReceived === null ? 0 : Math.max(stats.general.packetsReceived - previousPacketsReceived, 0);
				const deltaPacketsLost = previousPacketsLost === null ? 0 : Math.max(stats.general.packetsLost - previousPacketsLost, 0);
				const deltaPacketsTotal = deltaPacketsReceived + deltaPacketsLost;
				const lossRatePct = deltaPacketsTotal > 0 ? (deltaPacketsLost / deltaPacketsTotal) * 100 : 0;
				const deltaVideoBytes = previousNetworkVideoBytesReceived === null ? 0 : Math.max(stats.video.bytesReceived - previousNetworkVideoBytesReceived, 0);
				if (deltaPacketsReceived > 0) webrtc.recovery.traffic(statsStart * 1000);
				const bitrateMbps = deltaVideoBytes * 8 / intervalSeconds / 1e+6;
				applyNetworkQualitySample({
					network: webrtc.networkReport,
					rttMs: rtt,
					lossRatePct,
					deltaPacketsReceived,
					deltaPacketsLost,
					fps: stats.video.framesPerSecond || 0,
					bitrateMbps,
					jitterMs: Math.max(videoJitterMs || 0, 0),
					connectionType: stats.general.connectionType || 'NA'
				});
				previousPacketsReceived = stats.general.packetsReceived;
				previousPacketsLost = stats.general.packetsLost;
				previousNetworkVideoBytesReceived = stats.video.bytesReceived;

				// Format latency
				connectionStat.connectionLatency =  Math.max(connectionStat.connectionVideoLatency, connectionStat.connectionAudioLatency);

				statsStart = now;
				window.fps = connectionStat.connectionFrameRate

				if (webrtc._send_channel !== null && webrtc._send_channel.readyState === 'open') {
					// Send compact stats summary instead of full allReports
					// (allReports can be 5-15KB, exceeding DTLS/SCTP frame limits)
					var summary = {
						video: {
							bytesReceived: stats.video.bytesReceived,
							packetsReceived: stats.video.packetsReceived,
							packetsLost: stats.video.packetsLost,
							framesPerSecond: stats.video.framesPerSecond,
							frameWidth: stats.video.frameWidth,
							frameHeight: stats.video.frameHeight,
							codecName: stats.video.codecName,
							decoder: stats.video.decoder,
						},
						audio: {
							bytesReceived: stats.audio.bytesReceived,
							packetsReceived: stats.audio.packetsReceived,
							packetsLost: stats.audio.packetsLost,
							codecName: stats.audio.codecName,
						},
						general: {
							bytesReceived: stats.general.bytesReceived,
							bytesSent: stats.general.bytesSent,
							currentRoundTripTime: stats.general.currentRoundTripTime,
							connectionType: stats.general.connectionType,
						}
					};
					webrtc.sendDataChannelMessage(`_stats_video,${JSON.stringify(summary)}`);
				}
			}).catch((err) => {
				if (peer === webrtc?.peerConnection && !recoveryState) markNetworkQualitySampleFailed();
				if (debug) console.warn("[webrtc] Failed to collect connection stats:", err);
			});
		// Stats refresh interval (1000 ms)
		}, 1000);
	}

	let clipboardController = null;
	let clipboardUI = null;
	let clipboardNotice = null, clipboardNoticeTimer = null;
	function reportClipboardError(reason) {
		const zh = getLang() === 'zh';
		const messages = {
			unsupported: zh ? '服务端尚不支持可靠粘贴，请更新服务端后重新连接。' : 'Update the server and reconnect to enable clipboard paste.',
			text_required: zh ? '此次剪贴板没有可粘贴的文本。' : 'The clipboard does not contain text.',
			limit: zh ? '剪贴板内容过大或待处理操作过多。' : 'Clipboard size or pending operation limit exceeded.',
			busy: zh ? '远端正在处理另一次粘贴，请稍后再试。' : 'Another paste is still being delivered. Try again shortly.',
			remote_copy_timeout: zh ? '未收到远端复制文本，请重新复制。' : 'No remote copied text was received. Copy again.',
			remote_copy_failed: zh ? '未能接收本次复制内容，请根据复制提示处理后重新复制。' : 'The current copied content could not be received. Follow the copy notice and copy again.',
		};
		const message = messages[reason] || (zh ? '本次粘贴未能确认完成，请检查连接和输入焦点。' : 'Paste could not be confirmed. Check the connection and input focus.');
        showInputNotice(message);
    }
    function reportTextInputError(reason) {
        const zh = getLang() === 'zh';
        const messages = {
            disconnected: zh ? '文字未发送：应用连接已断开，请重新连接后输入。' : 'Text was not sent. Reconnect the application and try again.',
            no_focus: zh ? '文字未输入：请先点击应用中的编辑框。' : 'Click an editable field in the application before typing.',
            focus_changed: zh ? '输入目标已变化，本次文字已取消，请在当前编辑框重新输入。' : 'The input target changed. Enter the text again in the current field.',
            limit: zh ? '本次文字过长或待处理输入过多，请缩短内容后重试。' : 'Too much text or pending input. Use a smaller edit.',
            timeout: zh ? '未能确认文字输入，请检查连接及应用是否支持粘贴，再确认内容后重试。' : 'Text delivery could not be confirmed. Check the connection and application paste support before retrying.',
            delivery_failed: zh ? '应用未能接收文字，请检查编辑框及应用的粘贴支持。' : 'The application could not receive the text. Check its edit field and paste support.',
        };
        showInputNotice(messages[reason] || (zh ? '本次文字输入未完成，请检查连接及编辑框后重试。' : 'Text input did not complete. Check the connection and edit field.'));
    }
    function showInputNotice(message) {
		if (!clipboardNotice) {
			clipboardNotice = document.createElement('div');
			clipboardNotice.className = 'upload-toast error';
			clipboardNotice.setAttribute('role', 'alert');
			document.body.appendChild(clipboardNotice);
		}
		clipboardNotice.textContent = message;
		clearTimeout(clipboardNoticeTimer);
		clipboardNoticeTimer = setTimeout(() => { clipboardNotice?.remove(); clipboardNotice = null; }, 6000);
	}
	function handleWindowFocus() {
		if (window.__ivncViewActive !== false && !embeddedPreview && !appStreams?.coversDesktop()
			&& webrtc?._send_channel?.readyState === 'open') webrtc.sendDataChannelMessage('kr');
	}
	function handleWindowBlur() {
		clipboardController?.suspend();
	}


	return {
		initialize() {
			InitUI();
            if (window.__IVNC_EMBED__ && window.__ivncViewActive === undefined) window.__ivncViewActive = false;
			// Create the nodes and configure its attributes
			const appDiv = document.getElementById('app');
			let videoContainer = document.createElement("div");
			videoContainer.className = "video-container";

			playButtonElement = document.createElement('button');
			playButtonElement.id = 'playButton';
			playButtonElement.type = 'button';
			playButtonElement.textContent = tt('videoPlay');
			playButtonElement.classList.add('hidden');
			playButtonElement.addEventListener("click", playStream);

			statusDisplayElement = document.createElement('div');
			statusDisplayElement.id = 'status-display';
			statusDisplayElement.className = 'status-bar';
			if (!window.__IVNC_EMBED__) {
				announcement = document.createElement('div');
				announcement.setAttribute('role', 'status');
				announcement.setAttribute('aria-live', 'polite');
				announcement.style.cssText = 'position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)';
				videoContainer.appendChild(announcement);
			}
			statusDisplayElement.textContent = tt('videoConnecting');

			let overlayInput = document.createElement('input');
			overlayInput.type = 'text';
			overlayInput.readOnly = true;
			overlayInput.id = 'overlayInput';

			// prepare the video and audio elements
			videoElement = document.createElement('video');
			videoElement.id = 'stream';
			videoElement.className = 'video';
			videoElement.autoplay = true;
			videoElement.playsInline = true;
			videoElement.muted = true;
			videoElement.setAttribute('muted', '');
			videoElement.setAttribute('autoplay', '');
			videoElement.setAttribute('playsinline', '');
			// NOTE: Do NOT set contentEditable on the video element.
			// When a system IME is active (even in English mode), contentEditable
			// causes the browser to report keyCode===229 for ALL keystrokes,
			// which breaks keyboard input entirely.

			const hiddenFileInput = document.createElement('input');
			hiddenFileInput.type = 'file';
			hiddenFileInput.id = 'globalFileInput';
			hiddenFileInput.multiple = true;
			hiddenFileInput.style.display = 'none';
			document.body.appendChild(hiddenFileInput);
			hiddenFileInput.addEventListener('change', handleFileInputChange);

			videoContainer.appendChild(videoElement);
			videoContainer.appendChild(playButtonElement);

			// Most views never show a cursor or marks.
			agentCursorOverlay?.destroy();
			agentCursorOverlay = null;
			const agentOverlay = () => agentCursorOverlay ||= createAgentCursorOverlay({
				video: videoElement,
				inputElement: overlayInput,
				container: videoContainer,
				displayState: () => input?.displayState,
				onDismiss: through => {
					if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-agent-dismiss', through });
					else agentCursorControl?.dismissMarks(undefined, through);
				},
			});
			showAgentCursor = update => agentOverlay().cursor(update);
			const showAgentMarks = marks => {
				if (Array.isArray(marks) && (marks.length || agentCursorOverlay)) agentOverlay().marks(marks);
			};

			// Taskbar: trigger zone + bar
			const taskbarTrigger = document.createElement('div');
			taskbarTrigger.className = 'taskbar-trigger';
			const taskbar = document.createElement('div');
			taskbar.className = 'taskbar';
			taskbar.id = 'taskbar';
			toolbarController = createToolbar({
				element: taskbar,
				canReorder: !window.__IVNC_APP_VIEW__ && toolbarFeatureEnabled('console'),
				canRename: !window.__IVNC_APP_VIEW__ && toolbarFeatureEnabled('console'),
				activateWindow: (id, key) => {
					input?.resetScroll();
					if (!webrtc.sendDataChannelMessage(key ? `focus-key,${key}` : `focus,${id}`, true)) return false;
					appStreams?.activate(null);
					input?.restoreImeFocus(true);
					return true;
				},
				onAppAction: consoleController.openAppAction,
				onInteraction: (active) => active ? showTaskbar() : hideTaskbar(),
				// Window keys and app views belong to the console's desktop only.
				previewSource: window.__IVNC_APP_VIEW__ || window.__IVNC_EMBED__ ? null : (entry) => {
					if (entry.kind === 'desktop') return entry.windowKey ? windowPreviewSource(entry.windowKey) : null;
					const handle = appStreams?.peek(entry.appId);
					return handle ? streamPreviewSource(handle) : staticPreviewSource(entry.available === false ? entry.statusText : null);
				},
			});

			function focusDesktopInput() {
				if (window.__ivncViewActive !== false && !appStreams?.coversDesktop() && document.hasFocus()) {
					(!usesTouchKeyboard() && input?._imeModeActive ? input._imeTextarea : overlayInput)?.focus({ preventScroll: true });
				}
			}

			function focusApplication() {
				if (appStreams?.activeId()) appStreams.focusActive();
				else if (lastTaskbarData.windows?.length) focusDesktopInput();
			}

			function startAgent() {
				if (!viewportController || window.__ivncAuthRedirecting || window.__IVNC_APP_VIEW__
					|| window.__IVNC_EMBED__ || toolbarFeatures.agent !== true) return;
				agentPanel?.destroy();
				const agentClient = createAgentClient();
				agentCursorControl?.destroy();
				agentCursorControl = createAgentCursorControl({
					client: agentClient,
					overlay: { cursor: update => showAgentCursor(update), hide: () => agentCursorOverlay?.hide(), marks: showAgentMarks },
					streams: () => appStreams,
				});
				agentPanel = createAgentPanel({
					host: taskbar,
					client: agentClient,
					getTarget: () => currentAgentTarget(appStreams, lastTaskbarData.windows),
					focusApplication,
					activateTarget: target => {
						if (!appStreams || !target) return;
						appStreams.activate(target.app || null, { explicit: true });
					},
					followTarget: (id, stillViewing) => appStreams?.follow(id, stillViewing),
					openSettings: () => consoleController.openSection('agent'),
					onInteraction: () => viewportController?.layout(),
				});
				toolbarController.addTool(agentPanel.button, false, null, 0);
				viewportController.setSidebar(agentPanel.sidebar);
			}
			// Pin button (first element in taskbar)
			let taskbarPinned = getBoolParam('taskbar_pinned', true);
			taskbarVisibility?.destroy();
			taskbarVisibility = createToolbarVisibility({ element: taskbar, pinned: taskbarPinned,
				interacting: () => toolbarController?.interacting() || toolbarController?.holdingNotice() || desktopLauncher?.isOpen(), onChange: () => viewportController?.layout() });
			// SVG icons for pin states
			// Unpinned: tilted pin (📌 style)
			const pinSvgUnpinned = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><g transform="rotate(-45 12 12)"><path d="M12 17v5"/><path d="M9 11V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v7"/><path d="M5 15h14"/><path d="M9 11l-2 4h10l-2-4"/></g></svg>`;
			// Pinned: straight down pin
			const pinSvgPinned = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5"/><path d="M9 11V4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v7"/><path d="M5 15h14"/><path d="M9 11l-2 4h10l-2-4"/></svg>`;

			const pinBtn = document.createElement('div');
			pinBtn.className = 'taskbar-pin' + (taskbarPinned ? ' active' : '');
			pinBtn.innerHTML = taskbarPinned ? pinSvgPinned : pinSvgUnpinned;
			setLiveTitle(pinBtn, taskbarPinned ? 'unpinTaskbar' : 'pinTaskbar');
			pinBtn.addEventListener('click', (e) => {
				e.stopPropagation();
				taskbarPinned = !taskbarPinned;
				pinBtn.classList.toggle('active', taskbarPinned);
				taskbarVisibility.setPinned(taskbarPinned);
				pinBtn.innerHTML = taskbarPinned ? pinSvgPinned : pinSvgUnpinned;
				setLiveTitle(pinBtn, taskbarPinned ? 'unpinTaskbar' : 'pinTaskbar');
				setBoolParam('taskbar_pinned', taskbarPinned);
				viewportController?.layout();
			});
			toolbarController.addTool(pinBtn, true);
			if (!window.__IVNC_EMBED__) {
				gestureController = createGestureNavigation({
					navigate: direction => toolbarController?.navigate(direction),
					canNavigate: direction => !!toolbarController?.canNavigate(direction),
					canHandle: source => {
						if (document.hidden || toolbarController?.interacting() || document.documentElement.hasAttribute('data-ivnc-modal-blocked')) return false;
						if (source === window) return !appStreams?.coversDesktop();
						return !!appStreams?.isActiveFrame(source);
					},
				});
                // Swipe navigation is always available. Old local/URL off
                // preferences no longer control it; protected input yields per gesture.
                window.__ivncGestureNavigation = gestureController;
                document.documentElement.classList.add('ivnc-gesture-navigation');
                cleanupGestureEvents();
                const resetHiddenGesture = () => { if (document.hidden) gestureController?.reset(); };
                document.addEventListener('visibilitychange', resetHiddenGesture);
                cleanupGestureEvents = () => document.removeEventListener('visibilitychange', resetHiddenGesture);
			}

            displayModeButton = document.createElement('button');
            displayModeButton.type = 'button'; displayModeButton.className = 'taskbar-pin toolbar-display-mode';
            displayModeButton.innerHTML = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="3" y="3" width="18" height="18" rx="2"/><path d="M7 11V7h4m6 6v4h-4"/></svg>';
            displayModeButton.addEventListener('click', () => {
                setDisplayMode(displayMode === 'fit' ? 'fill' : 'fit');
            });
            syncDisplayModeButton();
            toolbarController.addTool(displayModeButton, true);


            let mobileKeyboardMode = getStringParam('mobile_keyboard_mode', 'ivnc');
            if (!['system', 'ivnc'].includes(mobileKeyboardMode)) mobileKeyboardMode = 'ivnc';
            const touchUsesVirtualKeyboard = () => usesTouchKeyboard() && !window.__IVNC_EMBED__ && mobileKeyboardMode === 'ivnc';
            const touchCaretActive = () => usesTouchKeyboard() && !!input?.textInput.focused();
            const activeVirtualTarget = () => appStreams?.activeInput?.() || input;
            function syncVirtualKeyboardCaret() {
                const targetInput = touchUsesVirtualKeyboard() ? activeVirtualTarget() : input;
                const active = usesTouchKeyboard() && !touchUsesVirtualKeyboard() && !!targetInput?.textInput.focused();
                viewportController?.caret(targetInput?.textInput.remote?.cursor, targetInput?.displayState?.desktop, active);
            }
            function ensureVirtualKeyboard() {
                if (!usesTouchKeyboard() || window.__IVNC_EMBED__) return null;
                if (virtualKeyboard) return virtualKeyboard;
                virtualKeyboard = createVirtualKeyboard({
                    getTarget: activeVirtualTarget,
                    surfaceOpacity: Math.max(10, Math.min(100, getIntParam('vkbd_opacity', 30))) / 100,
                    initialSize: getStringParam('vkbd_size', 'compact'),
                    initialLayout: (() => { try { return JSON.parse(getStringParam('vkbd_layout', 'null')); } catch (_) { return null; } })(),
                    initialPinned: getBoolParam('vkbd_pinned', false),
                    onSizeChange: value => setStringParam('vkbd_size', value),
                    onLayoutChange: value => setStringParam('vkbd_layout', value ? JSON.stringify(value) : null),
                    onPinnedChange: value => setBoolParam('vkbd_pinned', value),
                    onGeometryChange: element => {
                        if (virtualKeyboard?.isOpen()) viewportController?.virtualOverlay(element);
                    },
                    onVisibilityChange: active => {
                        input?.setVirtualKeyboardActive(active);
                        appStreams?.setVirtualKeyboardActive(active);
                        viewportController?.virtualOverlay(active ? virtualKeyboard.element : null);
                        syncVirtualKeyboardCaret();
                        syncImeButton();
                    },
                });
                if (virtualKeyboard.pinned() && touchUsesVirtualKeyboard()) requestAnimationFrame(() => virtualKeyboard?.open());
                return virtualKeyboard;
            }
            function virtualKeyboardSettingsSnapshot() {
                return {
                    type: 'ivnc-vkbd-settings',
                    mode: mobileKeyboardMode,
                    opacity: Math.max(10, Math.min(100, getIntParam('vkbd_opacity', 30))),
                    size: virtualKeyboard?.size?.() || (getStringParam('vkbd_size', 'compact') === 'standard' ? 'standard' : 'compact'),
                };
            }
            function sendVirtualKeyboardSettings(target) {
                if (!target?.postMessage) return;
                target.postMessage(virtualKeyboardSettingsSnapshot(), window.location.origin);
            }
            function broadcastVirtualKeyboardSettings() {
                for (const frame of document.querySelectorAll('iframe.web-console-frame')) {
                    try { sendVirtualKeyboardSettings(frame.contentWindow); } catch (_) {}
                }
            }
            function applyVirtualKeyboardSetting(key, value) {
                if (key === 'mode' && ['system', 'ivnc'].includes(value)) {
                    setMobileKeyboardMode(value, true);
                    if (value === 'system') {
                        virtualKeyboard?.close('mode');
                    } else {
                        if (!appStreams?.toggleIme(false)) input?.toggleImeMode(false);
                        if (virtualKeyboard?.pinned?.() || getBoolParam('vkbd_pinned', false)) ensureVirtualKeyboard()?.open();
                    }
                } else if (key === 'opacity') {
                    const percent = Math.max(10, Math.min(100, Math.round(Number(value) || 30)));
                    setIntParam('vkbd_opacity', percent);
                    virtualKeyboard?.setSurfaceOpacity(percent / 100);
                } else if (key === 'size' && ['compact', 'standard'].includes(value)) {
                    setStringParam('vkbd_size', value);
                    virtualKeyboard?.setSize(value);
                } else return;
                broadcastVirtualKeyboardSettings();
                syncImeButton();
            }
            virtualKeyboardSettingsBridge = { send: sendVirtualKeyboardSettings, apply: applyVirtualKeyboardSetting };
            function setMobileKeyboardMode(mode, persist = false) {
                if (!['system', 'ivnc'].includes(mode)) return;
                mobileKeyboardMode = mode;
                if (persist) {
                    setStringParam('mobile_keyboard_mode', mode);
                    broadcastVirtualKeyboardSettings();
                }
                if (!touchUsesVirtualKeyboard()) viewportController?.virtualOverlay(null);
                syncImeButton();
            }
            function toggleTouchKeyboard(desired) {
                if (touchUsesVirtualKeyboard()) return ensureVirtualKeyboard()?.toggle(desired);
                if (appStreams?.toggleIme(desired)) return appStreams.imeState() ?? true;
                return input?.toggleImeMode(desired);
            }


			// IME toggle button
			let imeModeActive = !usesTouchKeyboard() && !window.__IVNC_EMBED__ && getBoolParam('ime_mode', false);
			const imeSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2"/><text x="12" y="16" text-anchor="middle" font-size="11" fill="currentColor" stroke="none" font-weight="bold">中</text></svg>`;
			const imeBtn = document.createElement('button');
			imeBtn.type = 'button';
			imeBtn.id = 'keyboard-toggle';
			imeBtn.className = 'taskbar-pin' + (imeModeActive ? ' active' : '');
			imeBtn.innerHTML = usesTouchKeyboard() ? '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="2" y="5" width="20" height="14" rx="2"/><path d="M5 9h2m2 0h2m2 0h2m2 0h2M5 12h2m2 0h2m2 0h2m2 0h2M7 16h10"/></svg>' : imeSvg;
			setLiveTitle(imeBtn, usesTouchKeyboard() ? 'keyboardShow' : (imeModeActive ? 'imeOff' : 'imeOn'));
            const syncImeButton = () => {
                imeBtn.disabled = !!appStreams?.isPreviewing();
                const active = usesTouchKeyboard() ? (touchUsesVirtualKeyboard() ? !!virtualKeyboard?.isOpen() : (appStreams?.imeState() ?? !!input?.textInput.focused())) : imeModeActive;
                imeBtn.classList.toggle('active', active);
                setLiveTitle(imeBtn, usesTouchKeyboard() ? (active ? 'keyboardHide' : 'keyboardShow') : (active ? 'imeOff' : 'imeOn'));
                imeBtn.setAttribute('aria-label', imeBtn.title);
                imeBtn.setAttribute('aria-pressed', String(active));
            };
            const setImePreference = (enabled, persist = false, focus = false) => {
                if (usesTouchKeyboard()) return;
                imeModeActive = !!enabled;
                if (persist) {
                    if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-ime-preference', enabled: imeModeActive });
                    else setBoolParam('ime_mode', imeModeActive);
                }
                input?.setImeMode(imeModeActive, false);
                if (focus) input?.restoreImeFocus(true);
                appStreams?.syncImeMode(focus);
                syncImeButton();
            };
            // Remember intent before native button focus blurs the editor.
            // Cancelling pointerdown suppresses Safari's subsequent touch click.
            let keyboardWasActive, keyboardModeTimer = 0, keyboardModeToggled = false;
            const clearKeyboardModeTimer = () => { clearTimeout(keyboardModeTimer); keyboardModeTimer = 0; };
            imeBtn.addEventListener('pointerdown', () => {
                keyboardModeToggled = false;
                keyboardWasActive = usesTouchKeyboard() ? (touchUsesVirtualKeyboard() ? !!virtualKeyboard?.isOpen() : (appStreams?.imeState() ?? !!input?.textInput.focused())) : imeModeActive;
                if (!usesTouchKeyboard()) return;
                clearKeyboardModeTimer();
                keyboardModeTimer = setTimeout(() => {
                    keyboardModeToggled = true;
                    if (touchUsesVirtualKeyboard()) virtualKeyboard?.close('mode');
                    else if (!appStreams?.toggleIme(false)) input?.toggleImeMode(false);
                    setMobileKeyboardMode(touchUsesVirtualKeyboard() ? 'system' : 'ivnc', true);
                    toggleTouchKeyboard(true);
                }, 650);
            });
            imeBtn.addEventListener('pointerup', clearKeyboardModeTimer);
            imeBtn.addEventListener('pointerleave', clearKeyboardModeTimer);
            imeBtn.addEventListener('contextmenu', event => event.preventDefault());
            imeBtn.addEventListener('pointercancel', () => { clearKeyboardModeTimer(); keyboardWasActive = undefined; });
            imeBtn.addEventListener('keydown', () => { keyboardWasActive = undefined; });
            imeBtn.addEventListener('click', e => {
                e.stopPropagation();
                if (keyboardModeToggled) { keyboardModeToggled = false; keyboardWasActive = undefined; return; }
                const desired = keyboardWasActive === undefined ? undefined : !keyboardWasActive;
                keyboardWasActive = undefined;
                if (!usesTouchKeyboard()) { setImePreference(desired ?? !imeModeActive, true, true); return; }
                toggleTouchKeyboard(desired);
                syncImeButton();
            });
            syncImeButton();
			toolbarController.addTool(imeBtn, true);

            let navigationTarget = null;
            if (!window.__IVNC_APP_VIEW__) {
                for (const [action, key, path] of [
                    ['back', 'webBack', 'M19 12H5m7-7-7 7 7 7'],
                    ['forward', 'webForward', 'M5 12h14m-7-7 7 7-7 7'],
                    ['reload', 'webReload', 'M20 4v6h-6M20 10a8 8 0 1 0 0 5'],
                ]) {
                    const button = document.createElement('div');
                    button.id = 'web-' + action;
                    button.className = 'taskbar-pin';
                    button.innerHTML = '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="' + path + '"/></svg>';
                    setLiveTitle(button, key);
                    button.addEventListener('click', event => {
                        event.stopPropagation();
                        if (navigationTarget && appStreams?.webNavigationTarget() === navigationTarget)
                            navigationTarget.webNavigate(action);
                    });
                    toolbarController.addTool(button, false, () => !!navigationTarget);
                }
            }

			// File upload button
			const uploadSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" y1="3" x2="12" y2="15"/></svg>`;
			const uploadBtn = document.createElement('div');
			uploadBtn.className = 'taskbar-pin disabled';  // 初始为禁用状态
			uploadBtn.id = 'upload-btn';
			uploadBtn.innerHTML = uploadSvg;
			setLiveTitle(uploadBtn, 'uploadFile');
			uploadBtn.addEventListener('click', (e) => {
				e.stopPropagation();
				if (appStreams?.isPreviewing()) return;
				// Check if WebRTC data channel is open
				if (!appStreams?.activeId() && (!webrtc || !webrtc._send_channel || webrtc._send_channel.readyState !== 'open')) {
					console.warn('Cannot upload: data channel not ready');
					return;
				}
				// Trigger file input
				const hiddenInput = document.getElementById('globalFileInput');
				if (hiddenInput) {
					hiddenInput.click();
				}
			});
			toolbarController.addTool(uploadBtn, true);

			function routeDownloads() {
				const local = window.__IVNC_DOWNLOAD__ ? getBasePath() : null;
				downloads?.route(appStreams?.coversDesktop() ? appStreams.downloadBase() : local);
			}
			if (!window.__IVNC_EMBED__) {
				cleanupDownloads();
				downloads = registerOverlayController(createDownloads(toolbarController, formatFileSize));
				routeDownloads();
			}

			function captureTarget() {
				if (document.hidden || window.__IVNC_EMBED__) return null;
				if (appStreams?.coversDesktop()) return appStreams.captureTarget();
				return { key: window, name: window.__IVNC_UPLINK__?.application || tt(window.__IVNC_APP_VIEW__ ? 'captureApp' : 'captureDesktop'),
					remote: !!window.__IVNC_UPLINK__?.remote,
					transport: webrtc?._send_channel?.readyState === 'open' ? webrtc.uplink : null };
			}
			function routeMediaCapture(explicit = false) {
				if (!mediaCapture) return;
				mediaCapture.route(captureTarget(), explicit);
				syncCaptureButtons();
			}
			function toggleCapture(kind) {
				routeMediaCapture();
				mediaCapture?.toggle(kind);
			}

			if (!window.__IVNC_EMBED__) {
				const micSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 1a3 3 0 0 0-3 3v8a3 3 0 0 0 6 0V4a3 3 0 0 0-3-3z"/><path d="M19 10v2a7 7 0 0 1-14 0v-2"/><line x1="12" y1="19" x2="12" y2="23"/><line x1="8" y1="23" x2="16" y2="23"/></svg>`;
				const cameraSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M23 7l-7 5 7 5V7z"/><rect x="1" y="5" width="15" height="14" rx="2"/></svg>`;
				const micBtn = document.createElement('button');
				micBtn.type = 'button';
				micBtn.id = 'mic-toggle';
				micBtn.className = 'taskbar-pin';
				micBtn.innerHTML = micSvg;
				const camBtn = document.createElement('button');
				camBtn.type = 'button';
				camBtn.id = 'camera-toggle';
				camBtn.className = 'taskbar-pin';
				camBtn.innerHTML = cameraSvg;
				// Always reachable when the taskbar auto-hides or moves to overflow.
				const notice = document.createElement('div');
				notice.id = 'capture-notice';
				notice.hidden = true;
				const label = document.createElement('span');
				label.setAttribute('role', 'status');
				const stop = document.createElement('button');
				stop.type = 'button';
				stop.onclick = () => mediaCapture?.stopAll();
				notice.append(label, stop);
				document.body.append(notice);
				syncCaptureButtons = () => {
					const target = captureTarget();
					const name = target ? (target.remote ? tt('captureRemote') + ' · ' : '') + target.name : tt('captureNone');
					const messages = [];
					for (const [kind, btn, prefix, key] of [
						['audio', micBtn, 'mic', 'captureMic'], ['video', camBtn, 'camera', 'captureVideo'],
					]) {
						const state = mediaCapture?.state(kind) || 'off';
						const active = mediaCapture?.active(kind);
						const allowed = mediaCaptureAvailable() && target?.transport?.available(kind);
						const failed = !active && state !== 'off' && state !== 'stopping';
						btn.disabled = !active && !allowed;
						btn.classList.toggle('active', state === 'on');
						btn.classList.toggle('capture-error', failed);
						btn.setAttribute('aria-pressed', String(state === 'on'));
						btn.dataset.state = state;
						const action = tt(prefix + (active ? 'On' : 'Off'));
						const reason = !allowed && !active ? target?.transport?.reason(kind) || 'unavailable' : state;
						const detail = !mediaCaptureAvailable() ? tt(window.isSecureContext === false ? 'captureContext' : 'captureBrowser')
							: reason !== 'off' ? tt('captureReason', reason) : '';
						const follows = allowed && !target.remote && !window.__IVNC_APP_VIEW__;
						btn.title = [action, name, detail, follows ? tt('captureFollow') : ''].filter(Boolean).join(' · ');
						btn.setAttribute('aria-label', btn.title);
						if (active || failed) messages.push(tt(key) + ' ' + tt('captureReason', state));
					}
					notice.hidden = messages.length === 0;
					label.textContent = [name, ...messages].join(' · ');
					stop.textContent = tt('captureStop');
					if (!mediaCapture?.active('audio') && !mediaCapture?.active('video')) stop.textContent = '×';
				};
				micBtn.addEventListener('click', (e) => { e.stopPropagation(); toggleCapture('audio'); });
				camBtn.addEventListener('click', (e) => { e.stopPropagation(); toggleCapture('video'); });
				mediaCapture = createMediaCapture({ onState: syncCaptureButtons });
				window.__ivncMediaCapture = mediaCapture;
				const hide = () => mediaCapture?.stopAll();
				const translate = onLangChange(syncCaptureButtons);
				document.addEventListener('visibilitychange', routeVisibility);
				function routeVisibility() { routeMediaCapture(); }
				window.addEventListener('pagehide', hide);
				cleanupCapture = () => {
					translate();
					document.removeEventListener('visibilitychange', routeVisibility);
					window.removeEventListener('pagehide', hide);
					mediaCapture?.destroy();
					mediaCapture = window.__ivncMediaCapture = null;
					notice.remove();
				};
				syncCaptureButtons();
				toolbarController.addTool(micBtn, true);
				toolbarController.addTool(camBtn, true);
			}

			if (!window.__IVNC_APP_VIEW__ && toolbarFeatureEnabled('proxy')) {
				const proxySvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a7.8 7.8 0 0 0 0-6"/><path d="M4.6 9a7.8 7.8 0 0 0 0 6"/><path d="M16.2 4.9a12 12 0 0 1 0 14.2"/><path d="M7.8 19.1a12 12 0 0 1 0-14.2"/></svg>`;
				const proxyBtn = document.createElement('div');
				proxyBtn.className = 'taskbar-pin';
				proxyBtn.id = 'proxy-btn';
				proxyBtn.innerHTML = proxySvg;
				setLiveTitle(proxyBtn, 'proxyTooltip');
				proxyBtn.addEventListener('click', (e) => {
					e.stopPropagation();
					terminalController.minimize('auto');
					consoleController.minimize();
					proxyController.toggle();
				});
				proxyController.setButton(proxyBtn);
				toolbarController.addTool(proxyBtn);
			}

			if (!window.__IVNC_APP_VIEW__ && toolbarFeatureEnabled('terminal')) {
				const terminalSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>`;
				const terminalBtn = document.createElement('div');
				terminalBtn.className = 'taskbar-pin';
				terminalBtn.id = 'terminal-btn';
				terminalBtn.innerHTML = terminalSvg;
				setLiveTitle(terminalBtn, 'terminalTooltip');
				terminalBtn.addEventListener('click', (e) => {
					e.stopPropagation();
					proxyController.minimize();
					consoleController.minimize();
					terminalController.toggle();
				});
				terminalController.setButton(terminalBtn);
				toolbarController.addTool(terminalBtn);
			}

			if (!window.__IVNC_APP_VIEW__) {
				const consoleSvg = `<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15.5a3.5 3.5 0 1 0 0-7 3.5 3.5 0 0 0 0 7z"/><path d="M19.4 15a1.8 1.8 0 0 0 .36 1.98l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06A1.8 1.8 0 0 0 15 19.4a1.8 1.8 0 0 0-1 .6 1.8 1.8 0 0 0-.5 1.3V21a2 2 0 1 1-4 0v-.1A1.8 1.8 0 0 0 8.5 19.4a1.8 1.8 0 0 0-1.98.36l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.8 1.8 0 0 0 4.6 15a1.8 1.8 0 0 0-.6-1 1.8 1.8 0 0 0-1.3-.5H2.6a2 2 0 1 1 0-4h.1A1.8 1.8 0 0 0 4.6 8.5a1.8 1.8 0 0 0-.36-1.98l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.8 1.8 0 0 0 9 4.6a1.8 1.8 0 0 0 1-.6 1.8 1.8 0 0 0 .5-1.3V2.6a2 2 0 1 1 4 0v.1A1.8 1.8 0 0 0 15.5 4.6a1.8 1.8 0 0 0 1.98-.36l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.8 1.8 0 0 0 19.4 9c.2.37.57.6 1 .6h.1a2 2 0 1 1 0 4h-.1a1.8 1.8 0 0 0-1 .5z"/></svg>`;
				const consoleBtn = document.createElement('div');
				consoleBtn.className = 'taskbar-pin';
				consoleBtn.id = 'console-btn';
				consoleBtn.innerHTML = consoleSvg;
				setLiveTitle(consoleBtn, 'consoleTooltip');
				consoleBtn.addEventListener('click', (e) => {
					e.stopPropagation();
					proxyController.minimize();
					terminalController.minimize('auto');
					consoleController.toggle();
				});
				consoleController.setButton(consoleBtn);
				toolbarController.addTool(consoleBtn, true);
			}

			const connIndicator = document.createElement('div');
			connIndicator.className = 'taskbar-conn';
			connIndicator.id = 'conn-indicator';
			connIndicator.textContent = '—';
			setLiveTitle(connIndicator, 'connectionMode');
			connIndicator.style.cursor = 'pointer';
			connIndicator.style.pointerEvents = 'auto';
			connIndicator.addEventListener('click', (e) => {
				e.stopPropagation();
				window.open('/connect', '_blank');
			});
			networkQualityBadge = document.createElement('div');
			networkQualityBadge.className = 'taskbar-network-quality unknown';
			networkQualityBadge.id = 'network-quality';
			toolbarController.status.appendChild(networkQualityBadge);
			networkQualityBadge.tabIndex = 0;
			networkQualityBadge.setAttribute('role', 'button');
			resetNetworkQuality('unknown');
			toolbarController.status.appendChild(connIndicator);

			// Embedded stream tabs use the parent page's toolbar.
			if (!window.__IVNC_EMBED__) {
				document.body.appendChild(taskbarTrigger);
				document.body.appendChild(taskbar);
			}

			const showTaskbar = () => taskbarVisibility?.show();
			const hideTaskbar = () => taskbarVisibility?.hide();
			// overlayInput captures all pointer events, so taskbar-trigger
			// never receives mouseenter. Detect bottom-edge hover via
			// mousemove on the document instead.
			let atBottomEdge = false;
			const handleTaskbarEdge = (e) => {
				if (window.__IVNC_EMBED__) {
					const edge = e.clientY >= window.innerHeight - 6;
					if (edge && !atBottomEdge) window.parent.postMessage({ type: 'ivnc-edge-hover' }, window.location.origin);
					atBottomEdge = edge;
				} else if (e.clientY >= window.innerHeight - 6) {
					showTaskbar();
				} else if (e.clientY < window.innerHeight - taskbar.getBoundingClientRect().height - 6 && !taskbar.contains(e.target)) {
					// The hover preview extends above the toolbar's own height.
					hideTaskbar();
				}
			};
			cleanupTaskbarEvents();
			document.addEventListener('mousemove', handleTaskbarEdge);
			taskbar.addEventListener('mouseenter', showTaskbar);
			taskbar.addEventListener('mouseleave', hideTaskbar);
			cleanupTaskbarEvents = () => {
				document.removeEventListener('mousemove', handleTaskbarEdge);
				taskbar.removeEventListener('mouseenter', showTaskbar);
				taskbar.removeEventListener('mouseleave', hideTaskbar);
			};

			// A parent ignores messages from a view it already replaced.
			const postToParent = (message) => {
				if (window.__IVNC_EMBED__) window.parent.postMessage({ ...message, view: window.location.pathname }, window.location.origin);
			};
			if (window.__IVNC_APP_VIEW__) {
				window.__ivncHasWindows = false;
				const standalone = !window.__IVNC_EMBED__ && createWindowNotice(videoContainer);
				appWindows = watchWindows(() => playing() && !showStart, state => {
					if (standalone) standalone.paint(state);
					else postToParent({ type: 'ivnc-view-window', state });
				});
			} else {
				appStreams = createAppStreams({
					viewport: videoContainer,
					onWindowAction: toolbarFeatureEnabled('console') ? toolbarController.windowAction : null,
					onAgentDismiss: (id, through) => agentCursorControl?.dismissMarks(id, through),
                    displayMode: () => displayMode,
					onDisplayChange: () => fitNotice?.update(),
                    imeMode: () => usesTouchKeyboard() ? null : imeModeActive,
                    onImePreference: enabled => setImePreference(enabled, true),
                    onImeError: reportTextInputError,
                    onTextInputState: () => { virtualKeyboard?.refreshContext(); syncVirtualKeyboardCaret(); },
                    onScreenDoubleTap: () => { if (touchUsesVirtualKeyboard() && !virtualKeyboard?.isOpen()) ensureVirtualKeyboard()?.open(); },
					onCaptureTarget: routeMediaCapture,
					onDownload: data => downloads?.ready(data),
					onFrameReady: doc => doc?.documentElement?.classList.toggle('ivnc-gesture-navigation', !!gestureController?.enabled()),
					onChange: () => {
						fitNotice?.update();
						appNotice?.sync();
						routeDownloads();
						renderNetworkQualityBadge();
						agentCursorControl?.sync();
                        const target = appStreams?.webNavigationTarget?.() || null;
                        if (navigationTarget !== target) {
                            navigationTarget = target;
                            toolbarController.refreshTools();
                        }
						const currentVirtualTarget = appStreams?.activeInput?.() || input;
						if (currentVirtualTarget !== lastVirtualTargetInput) {
							lastVirtualTargetInput = currentVirtualTarget;
							virtualKeyboard?.cancelComposition();
						}
						renderTaskbar();
						syncImeButton();
						const previewing = !!appStreams?.isPreviewing();
						uploadBtn.toggleAttribute('data-preview-disabled', previewing);
						uploadBtn.setAttribute('aria-disabled', String(previewing));
						webrtc?.setAudioMuted(previewing);
						const covered = !!appStreams?.coversDesktop();
						if (covered !== mainCovered) {
							mainCovered = covered;
							input?.setViewActive(!covered);
							startupInput?.update();
							updateStatusDisplay();
							webrtc?.playback?.setActive(!covered);
							clipboardController?.cancel();
							sendClientActivity('view-switch');
						}
						routeMediaCapture();
					},
					// Pointer over a stream iframe never reaches this document.
					onEdgeHover: () => {
						showTaskbar();
						hideTaskbar();
					},
				});
				window.__ivncLocalDisplayId = () => appStreams?.localDisplay()?.id || '';
				fitNotice = createFitNotice(appStreams, () => !!lastTaskbarData.windows?.length);
				desktopLauncher = createDesktopLauncher(appStreams, consoleController, playing, {
					refocus: focusApplication, onToggle: open => open ? showTaskbar() : hideTaskbar(),
				});
				if (desktopLauncher?.button) toolbarController.addAppControl(desktopLauncher.button);
				toolbarController.addAppControl(appStreams.multiAppButton);
			}

			videoContainer.appendChild(statusDisplayElement);
			videoContainer.appendChild(overlayInput);
			appDiv.appendChild(videoContainer);
			viewportController?.destroy();
			viewportController = createViewport({
				root: appDiv, container: videoContainer, video: videoElement, overlay: overlayInput,
				cancelTouch: () => input?.cancelTouch(),
				toolbar: taskbar, isToolbarReserved: () => taskbarVisibility.isReserved(), embedded: !!window.__IVNC_EMBED__,
				onChange: ({ changed }) => {
					input?.resize();
					appStreams?.layout();
					desktopLauncher?.layout();
					fitNotice?.update();
					if (changed) postToParent({ type: 'ivnc-view-display' });
					agentCursorOverlay?.layout();
					updateVideoImageRendering();
					updateOverlayModalScale();
					if (changed) resizeStart();
				},
			});

			// Fetch locally stored application data
			appName = window.location.pathname.endsWith("/") && (window.location.pathname.split("/")[1]) || "webrtc";
			debug = getBoolParam('debug', false);
			setBoolParam('debug', debug);
			// TCP-only: ignore legacy relay switch setting entirely.
            scaleLocal = window.__IVNC_EMBED__ || getBoolParam('scaleLocallyManual', true);
			videoBitRate = getIntParam('video_bitrate', videoBitRate);
			setIntParam('video_bitrate', videoBitRate);
			videoFramerate = getIntParam('framerate', videoFramerate);
			setIntParam('framerate', videoFramerate);
			audioBitRate = getIntParam('audio_bitrate', audioBitRate);
			setIntParam('audio_bitrate', audioBitRate);
            // Migrate only the local fit/original preference; discard old global dimensions.
            const legacyNative = !window.__IVNC_EMBED__ && getBoolParam('is_manual_resolution_mode', false) && !getBoolParam('scaleLocallyManual', true);
            displayMode = window.__IVNC_EMBED__ ? 'fit' : normalizeDisplayMode(getStringParam('display_mode', legacyNative ? 'fill' : 'fit')) || 'fit';
            if (!window.__IVNC_EMBED__) {
                setIntParam('manual_width', null); setIntParam('manual_height', null);
                setBoolParam('is_manual_resolution_mode', false);
            }
            setDisplayMode(displayMode);
			encoder = getStringParam('encoder_rtc', 'x264enc');
			setStringParam('encoder_rtc', encoder)
			useCssScaling = getBoolParam('useCssScaling', true);  // TODO: need to handle hiDPI
			setBoolParam('useCssScaling', useCssScaling);

			// listen for dashboard messages (Dashboard -> core client)
			window.addEventListener("message", handleMessage);
			// listen for file upload event
			window.addEventListener('requestFileUpload', handleRequestFileUpload);
			// handlers to handle the drop in files/directories for upload
			overlayInput.addEventListener('dragover', handleDragOver);
			overlayInput.addEventListener('drop', handleDrop);

			// WebRTC entrypoint, connect to the signaling server
			var pathname = window.location.pathname;
			pathname = pathname.slice(0, pathname.lastIndexOf("/") + 1);
			var protocol = (location.protocol == "http:" ? "ws://" : "wss://");
			var signaling = new WebRTCDemoSignaling(new URL(protocol + window.location.host + pathname + (window.__IVNC_APP_VIEW__ ? "webrtc" : appName + "/signaling/")));
			webrtc = new WebRTCDemo(signaling, videoElement, 1);
			if (appStreams) appNotice = createAppNotice(appStreams, webrtc);
			webrtc.onuploadmessage = uploads.message;
			if (embeddedPreview) {
				webrtc.playback.setActive(false);
				webrtc.setAudioMuted(true);
			}
            window.__ivncWebRTC = webrtc;

            window.addEventListener('ivnc-overlay-interaction', () => { if (!virtualKeyboard?.pinned?.()) virtualKeyboard?.close('overlay'); });
            document.addEventListener('visibilitychange', () => { if (document.hidden && !virtualKeyboard?.pinned?.()) virtualKeyboard?.close('hidden'); });
            window.addEventListener('ivnc-auth-ended', () => {
                startupInput?.cancel();
                terminalController.destroy();
                virtualKeyboardSettingsBridge = null;
                virtualKeyboard?.destroy(); virtualKeyboard = null;
                cleanupCapture();
                clipboardController?.cancel();
                gestureController?.reset();
                input?.setViewActive(false);
				agentCursorControl?.destroy(); agentCursorControl = null;
				agentCursorOverlay?.destroy(); agentCursorOverlay = null;
				agentPanel?.destroy(); agentPanel = null;
				appNotice?.destroy(); appNotice = null;
				fitNotice?.destroy(); fitNotice = null;
				desktopLauncher?.destroy(); desktopLauncher = null;
				appWindows?.destroy(); appWindows = null;
				appStreams?.destroy(); appStreams = null;
                cleanupDownloads();
                cleanupUploads();
                webrtc?.destroy();
            }, { once: true });
			if (window.__IVNC_APP_VIEW__ && !window.__IVNC_EMBED__) {
				window.addEventListener('ivnc-view-ended', () => downloads?.route(null), { once: true });
			}
			webrtc.ondownloadmessage = data => {
				if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-download', data });
				else if (!appStreams?.coversDesktop()) downloads?.ready(data);
			};
			function publishPlayback() {
				updateStatusDisplay();
				if (ended) return;
				const playback = recoveryState || videoPlaybackState;
				postToParent({ type: 'ivnc-view-state', state: playback === 'playing' ? 'connected' : 'connecting', playback });
			}
			function endView(reason) {
				if (ended) return;
				ended = reason === 'administrator' ? 'administrator' : 'accessEnded';
				recoveryState = null;
				webrtc.inputBlocked = true;
				cleanupUploads();
				webrtc.ondatachannelclose();
				webrtc.destroy();
				updateStatusDisplay();
				postToParent(reason === 'expired' ? { type: 'ivnc-reopen' } : { type: 'ivnc-view-state', state: 'ended', reason });
			}
			window.addEventListener('ivnc-view-ended', event => endView(event.detail), { once: true });
			let suspendedChannel = null;
			webrtc.recovery = recovery.addPeer({
				view: window.__IVNC_APP_VIEW__ ? location.pathname : null,
				ping: () => {
					if (webrtc._send_channel?.readyState === 'open') webrtc.sendDataChannelMessage('_input,1');
				},
				abort: () => webrtc.closePeer(),
				replace: () => webrtc.reset(),
				expired: (reason = 'expired') => endView(reason),
				changed(value) {
					const wasBlocked = webrtc.inputBlocked;
					recoveryState = value;
					webrtc.inputBlocked = !!value;
					if (value) uploads.suspend();
					else uploads.reconnect();
					if (value && !wasBlocked) {
						startupInput.cancel();
						clipboardController?.cancel(false);
						gestureController?.reset();
						toolbarController?.resetNavigation();
						if (input?.inputAttached) {
							suspendedChannel = webrtc._send_channel;
							input.detach_context();
						}
					} else if (!value && suspendedChannel === webrtc._send_channel && suspendedChannel?.readyState === 'open') {
						suspendedChannel = null;
						webrtc.sendDataChannelMessage('_input,1');
						input.attach_context();
						if (videoPlaybackState === 'playing') webrtc.playback.resume();
					}
					resetNetworkQuality(value ? 'offline' : 'unknown');
					publishPlayback();
				},
			});
			window.addEventListener('pagehide', event => {
				if (event.persisted) return;
				appWindows?.destroy(); appWindows = null;
				cleanupUploads();
				webrtc?.recovery.destroy();
			});
			webrtc.onplaybackstatechange = ({ state }) => {
				videoPlaybackState = state;
				startupInput.update();
				showStart = ['blocked', 'no-data', 'decode-error', 'playback-error', 'connection-error', 'unsupported'].includes(state);
				if (state === 'unsupported' || state === 'connection-error') {
					startupInput.cancel();
					webrtc.recovery.stop();
					resetNetworkQuality('offline');
				}
				publishPlayback();
			};
			if (window.__IVNC_EMBED__) {
				window.addEventListener('message', (event) => {
					if (event.origin !== window.location.origin || event.source !== window.parent) return;
					const message = event.data || {};
					if (message.view && message.view !== window.location.pathname) return;
					const open = webrtc._send_channel?.readyState === 'open';
					if (message.type === 'ivnc-view-active') {
						const active = !!message.active;
						const wasActive = window.__ivncViewActive;
						const wasPreview = embeddedPreview;
						input?.setViewActive(active);
						window.__ivncViewActive = active;
						embeddedPreview = message.preview === true;
						embeddedVisible = message.visible ?? active;
						startupInput.update();
						webrtc.setAudioMuted(embeddedPreview || message.muted === true);
						webrtc.playback.setActive(embeddedVisible);
						if (embeddedPreview && !embeddedVisible && !videoElement.paused) videoElement.pause();
						if (active && (!wasActive || wasPreview)) webrtc.playback.resume();
						// Release held keys when the tab is switched away.
						if (!active) clipboardController?.cancel();
						sendClientActivity('view-switch');
                        // The parent owns focus. Repeated ready/active messages
                        // must not pull it out of a local settings/terminal UI.
					} else if (message.type === 'ivnc-unmute') {
						webrtc.unmuteAudio();
					} else if (message.type === 'ivnc-upload' && Array.isArray(message.files)) {
						if (open && !embeddedPreview) uploads.upload(message.files);
					} else if (message.type === 'ivnc-virtual-keyboard-state' && typeof message.active === 'boolean') {
                        input?.setVirtualKeyboardActive(message.active);
                        viewportController?.caret(input?.textInput.remote?.cursor, input?.displayState?.desktop, touchCaretActive());
					} else if (message.type === 'ivnc-ime-mode' && typeof message.enabled === 'boolean'
                        && message.view === window.location.pathname) {
                        setImePreference(message.enabled);
                        input?.restoreImeFocus();

					} else if (message.type === 'ivnc-agent-cursor') {
						if (message.hidden) agentCursorOverlay?.hide();
						else showAgentCursor(message);
					} else if (message.type === 'ivnc-agent-marks' && message.view === window.location.pathname) {
						showAgentMarks(message.marks);
					}
				});
				// Messages the parent sent on iframe load may predate the listener above.
				postToParent({ type: 'ivnc-view-ready' });
			}
			const send = (data, isCurrent = null) => {
				if (embeddedPreview || webrtc.inputBlocked) return false;
				agentCursorOverlay?.input(data);
				if (startupInput.capturing) return startupInput.record(data, isCurrent);
				if (webrtc._send_channel?.readyState !== 'open') return false;
				if (clipboardController) return clipboardController.sendInput(data, isCurrent);
				if (isCurrent && !isCurrent()) return false;
				return webrtc.sendDataChannelMessage(data, true);
			}
			input = new Input(overlayInput, send, false, 0, useCssScaling);
			startupInput = createStartupInput(webrtc, input, () => videoPlaybackState === 'playing' && !recovery.offline
				&& !webrtc.inputBlocked && !document.hidden && !mainCovered && !embeddedPreview
				&& window.__ivncViewActive !== false && (!window.__IVNC_EMBED__ || embeddedVisible));
            // Releases and cancellation must reach the old connection even
            // after it becomes inactive; they must not wait behind a paste.
            input.sendControl = data => !embeddedPreview && (startupInput.capturing
                ? startupInput.record(data, null, true)
                : webrtc._send_channel?.readyState === 'open' && webrtc.sendDataChannelMessage(data));
			window.__ivncInput = input;
			input.onimepreferencechange = enabled => setImePreference(enabled, true);
            input.ontextinputerror = reason => {
                if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-ime-error', reason });
                else reportTextInputError(reason);
            };
            input.onscreendoubletap = () => {
                if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-screen-doubletap' });
                else if (touchUsesVirtualKeyboard() && !virtualKeyboard?.isOpen()) ensureVirtualKeyboard()?.open();
            };
            if (!usesTouchKeyboard()) input.setImeMode(imeModeActive, false);
            if (usesTouchKeyboard() && !window.__IVNC_EMBED__) ensureVirtualKeyboard();
            lastVirtualTargetInput = activeVirtualTarget();
			input.setViewActive(window.__ivncViewActive !== false && !appStreams?.coversDesktop());
			input.gestureNavigation = () => {
				if (!window.__IVNC_EMBED__) return gestureController;
				try { return window.parent.__ivncGestureNavigation || null; } catch (_) { return null; }
			};


			// assign the handlers to respective objects
			// TODO: Need to handle the logEntries and DebugEntries list
			signaling.onstatus = (message) => {
				logEntries.push(applyTimestamp("[signaling] " + message));
				console.log("[signaling] " + message);
			};
			signaling.onerror = (message) => {
				logEntries.push(applyTimestamp("[signaling] [ERROR] " + message))
				console.log("[signaling ERROR] " + message);
				if (message.startsWith('SESSION_ERROR: SDP error:') && webrtc.retryDownlink()) return;
				if (message.includes('IVNC_VIDEO_UNSUPPORTED')) webrtc.playback.fail('unsupported', message);
				else if (/SESSION_ERROR|[Tt]oo many application|\(429 |session limit/.test(message)) webrtc.playback.fail('connection-error', message);
				else if (/\(40[13] /.test(message)) endView('revoked');
			};

			signaling.ondisconnect = () => {
				startupInput.cancel();
				webrtc.recovery.socketClosed();
			};

			// Send webrtc status and error messages to logs.
			webrtc.onstatus = (message) => {
				logEntries.push(applyTimestamp("[webrtc] " + message));
				console.log("[webrtc] " + message);
			};
			webrtc.onerror = (message) => {
				logEntries.push(applyTimestamp("[webrtc] [ERROR] " + message));
				console.log("[webrtc] [ERROR] " + message);
			};

			if (debug) {
				signaling.ondebug = (message) => { debugEntries.push("[signaling] " + message); };
				webrtc.ondebug = (message) => { debugEntries.push(applyTimestamp("[webrtc] " + message)) };
			}

			webrtc.ongpustats = async (stats) => {
				// Gpu stats for the Dashboard to render
				window.gpu_stats = stats;
			}

			webrtc.onconnectionstatechange = (state) => {
				videoConnected = state;
				if (['disconnected', 'failed', 'closed'].includes(state)) startupInput.cancel();
				if (['failed', 'closed'].includes(state)) {
					webrtc.recovery.failed();
					uploads.disconnect();
					gestureController?.reset();
					toolbarController?.resetNavigation();
				}
				if (videoConnected === "connected") {
					// Repeatedly emit minimum latency target
					webrtc.peerConnection.getReceivers().forEach((receiver) => {
						let intervalLoop = setInterval(async () => {
							if (receiver.track.readyState !== "live" || receiver.transport.state !== "connected") {
								clearInterval(intervalLoop);
								return;
							} else {
								receiver.jitterBufferTarget = receiver.jitterBufferDelayHint = receiver.playoutDelayHint = 0;
							}
						}, 15);
					});
					if (!statWatchEnabled) {
						enableStatWatch();
					}
					resetNetworkQuality('unknown');
				}
				updateStatusDisplay();
			};

			webrtc.onuplinkchange = () => {
				routeMediaCapture();
				postToParent({ type: 'ivnc-view-ready' });
			};
			const clearDisplayState = () => {
				window.__ivncDisplayState = null;
				fitNotice?.update();
				postToParent({ type: 'ivnc-view-display' });
			};
			webrtc.ondatachannelopen = () => {
				appNotice?.sync(true);
				appWindows?.taskbar(null);
				webrtc.recovery.alive();
				uploads.reconnect();
				startupInput.update();
				lastSentResolution = null;
				console.log("Data channel opened");
				routeMediaCapture();
				clearDisplayState();
				// Bind input handlers.
				input.setInputCapabilities(null);
				if (!input.inputAttached) input.attach();
				clipboardController?.connected();
				if (input.displayState) input.setDisplayState(null);
				webrtc.sendDataChannelMessage("_probe,1");
				webrtc.sendDataChannelMessage("_display,1");
				webrtc.sendDataChannelMessage(`_key_repeat,1,${Math.floor(performance.now())}`);
				webrtc.sendDataChannelMessage("_input,1");
				loadLastSessionSettings();
				fetchInitialIPv4();
				sendClientPersistedSettings();
				sendClientBrowserFeatures();
				startClientActivityReporting();
				startupInput.open();

                // Restore desired state, never toggle on reconnect. Embedded
                // views inherit the parent's latest preference, not storage.
                if (!usesTouchKeyboard()) {
                    input.setImeMode(imeModeActive, false);
                    input.restoreImeFocus();
                }
                postToParent({ type: 'ivnc-view-ready' });

				// Enable upload button
				const uploadBtn = document.getElementById('upload-btn');
				if (uploadBtn) {
					uploadBtn.classList.remove('disabled');
				}

				// Send client-side metrics over data channel every 5 seconds
				if (metricsLoopId) {
					clearInterval(metricsLoopId);
				}
				metricsLoopId = setInterval(async () => {
					if (connectionStat.connectionFrameRate === parseInt(connectionStat.connectionFrameRate, 10))webrtc.sendDataChannelMessage(`_f,${connectionStat.connectionFrameRate}`);
					if (connectionStat.connectionLatency === parseInt(connectionStat.connectionLatency, 10)) webrtc.sendDataChannelMessage(`_l,${connectionStat.connectionLatency}`);
				}, 5000)
			}

			webrtc.ondatachannelclose = () => {
				desktopLauncher?.taskbar(null);
				appWindows?.taskbar(null);
				clearDisplayState();
				startupInput.cancel();
				suspendedChannel = null;
				uploads.disconnect();
				webrtc.networkReport = null;
				routeMediaCapture();
				postToParent({ type: 'ivnc-view-ready' });
				gestureController?.reset();
				toolbarController?.resetNavigation();
				lastSentResolution = null;
				clearTimeout(resizeTimer); resizeTimer = null;
				resetNetworkQuality('offline');
				stopClientActivityReporting();
				clearInterval(metricsLoopId);
				clipboardController?.disconnected();
				input.detach();
				// Disable upload button
				const uploadBtn = document.getElementById('upload-btn');
				if (uploadBtn) {
					uploadBtn.classList.add('disabled');
				}
			}

			input.onmenuhotkey = () => {
				showDrawer = !showDrawer;
			}

            input.onimetoggle = active => {
                syncImeButton();
                if (touchUsesVirtualKeyboard()) syncVirtualKeyboardCaret();
                else viewportController?.caret(input.textInput.remote?.cursor, input.displayState?.desktop, touchCaretActive());
                postToParent({ type: 'ivnc-ime-state', active });
            };

			webrtc.onplaystreamrequired = () => {
				showStart = true;
				updateStatusDisplay();
			}

			// Unmute audio on first user interaction (registered once)
			if (!webrtc._unmuteListenersBound) {
				webrtc._unmuteListenersBound = true;
				const unmuteOnInteraction = () => {
					webrtc.unmuteAudio();
					document.removeEventListener('click', unmuteOnInteraction);
					document.removeEventListener('keydown', unmuteOnInteraction);
				};
				document.addEventListener('click', unmuteOnInteraction);
				document.addEventListener('keydown', unmuteOnInteraction);
			}

			// Actions to take whenever window changes focus
			window.addEventListener('focus', handleWindowFocus);
			window.addEventListener('blur', handleWindowBlur);

			clipboardController?.destroy();
			clipboardUI?.destroy();
			clipboardUI = createClipboardUI({
				getController: () => clipboardController,
				restoreFocus: focusDesktopInput,
			});
			clipboardController = createClipboard({
				webrtc, overlay: overlayInput, imeTarget: () => input?._imeTextarea,
				isActive: () => !webrtc.inputBlocked && window.__ivncViewActive !== false && !appStreams?.coversDesktop() && document.visibilityState !== 'hidden',
				isViewActive: () => window.__ivncViewActive !== false && !appStreams?.coversDesktop(),
				getTarget: () => lastTaskbarData?.windows?.find(w => w.focused)?.id,
				report: reportClipboardError,
				onCopyState: state => clipboardUI?.update(state),
				diagnostic: details => console.debug('[clipboard]', details),
			});
			input.clipboard = clipboardController;
			window.__ivncClipboard = clipboardController;
			webrtc.onclipboardcontent = clipboardController.receive;
			webrtc.onclipboardformats = clipboardController.receiveFormats;
			webrtc.onclipboardmessage = clipboardController.message;

			webrtc.oncursorchange = (cursorData) => {
				input.updateServerCursor(cursorData);
			}

			webrtc.ontaskbarupdate = (data) => {
				lastTaskbarData = data || {};
				appWindows?.taskbar(data);
				if (window.__IVNC_APP_VIEW__ && window.__ivncHasWindows !== !!data?.windows?.length) {
					window.__ivncHasWindows = !window.__ivncHasWindows;
					postToParent({ type: 'ivnc-view-display' });
				}
				desktopLauncher?.taskbar(data);
				if (appStreams) appStreams.update(lastTaskbarData.apps || []);
				appNotice?.taskbar(lastTaskbarData.apps || []);
				fitNotice?.update();
				renderTaskbar(true);
			}

			// Window tabs come from the compositor, stream tabs from app-streams.js.
			function renderTaskbar(reveal = false) {
				if (!toolbarController) return;
				const streams = appStreams ? appStreams.tabs() : [];
				toolbarController.update(lastTaskbarData, streams, !!appStreams?.coversDesktop());
				agentPanel?.refreshTarget();
				if (!(lastTaskbarData.windows || []).length && !streams.length && !appStreams?.isPreviewing()) {
					taskbarVisibility.hide({ immediate: true });
				} else if (reveal && !taskbarPinned) {
					showTaskbar();
				}
			}

			webrtc.onsystemaction = (action) => {
				webrtc._setStatus("Executing system action: " + action);
				if (action === 'reload') {
					webrtc.recovery.retry();
				} else {
					webrtc._setStatus('Server sent acknowledgement for ' + action);
				}
			}

			webrtc.onlatencymeasurement = (latency_ms) => {
				serverLatency = latency_ms * 2.0;
			}

			webrtc.onsystemstats = async (stats) => {
				// Dashboard takes care of data validation
				window.system_stats = stats;
			}

            webrtc.ontextinputstate = state => {
                input?.setTextInputState(state);
                if (touchUsesVirtualKeyboard()) syncVirtualKeyboardCaret();
                else viewportController?.caret(state?.cursor, input?.displayState?.desktop, touchCaretActive());
                if (window.__IVNC_EMBED__) postToParent({ type: 'ivnc-text-input-state', state });
                else virtualKeyboard?.refreshContext();
            };
            webrtc.ontextinputresult = data => input?.textInputResult(data);
            webrtc.oninputcapabilities = data => input?.setInputCapabilities(data);
            webrtc.ondisplaystate = state => {
                if (state?.protocol !== 1) return;
                window.__ivncDisplayState = state;
                input?.setDisplayState(state);
                viewportController?.layout();
                postToParent({ type: 'ivnc-view-display' });
            };
            webrtc.onserversettings = (obj) => {
				console.log("Received server settings payload:", obj.settings);
				const changes = sanitizeAndStoreSettings(obj.settings);
				window.postMessage({ type: 'serverSettings', payload: obj.settings }, window.location.origin);
				if (Object.keys(changes).length > 0) {
						// TODO: server-side handling of settings updates
						// console.log('Client settings were sanitized by server rules. Sending updates back to server:', changes);
						handleSettingsMessage(changes);
				}

			}


			// TCP-only: directly connect using the SDP answer's TCP candidate.
			const windowResolution = input.getWindowResolution();
			signaling.currRes = windowResolution;
			firstSignal.then(startAgent);
			webrtc.connect();
			webrtc._send_channel?.addEventListener('error', startupInput.cancel, { once: true });
			const socket = signaling._ws_conn;
			if (socket?.readyState === WebSocket.CONNECTING) {
				for (const type of ['open', 'error', 'close']) socket.addEventListener(type, releaseSockets, { once: true });
			} else releaseSockets();
		},
		cleanup() {
			startupInput?.cancel();
			cleanupCapture();
			stopPlaybackLanguageUpdates();
			stopDisplayModeLanguageUpdates();
			cleanupDownloads();
			cleanupUploads();
			webrtc?.destroy();
			clearTimeout(resizeTimer); resizeTimer = null;
			viewportController?.destroy(); viewportController = null;
			taskbarVisibility?.destroy(); taskbarVisibility = null;
			cleanupTaskbarEvents(); cleanupTaskbarEvents = () => {};
			clipboardController?.destroy(); clipboardController = null;
			clipboardUI?.destroy(); clipboardUI = null;
			window.__ivncClipboard = null;
			clipboardNotice?.remove(); clipboardNotice = null;
			clearTimeout(clipboardNoticeTimer);
			agentCursorControl?.destroy(); agentCursorControl = null;
			agentCursorOverlay?.destroy(); agentCursorOverlay = null;
			input?.destroy();
			window.__ivncInput = null;
			// reset the data
			window.isManualResolutionMode = false;
			window.fps = 0;

			// remove the listeners
			window.removeEventListener("message", handleMessage);
			window.removeEventListener("resize", resizeStart);
			window.removeEventListener("requestFileUpload", handleRequestFileUpload);
			window.removeEventListener("focus", handleWindowFocus);
			window.removeEventListener("blur", handleWindowBlur);

			// temporary workaround to nullify/reset the variables
			appName = null;
			videoBitRate = 8000;
			videoFramerate = 60;
			audioBitRate = 128000;
			showStart = false;
			videoPlaybackState = 'connecting';
			showDrawer = false;
			logEntries = [];
			debugEntries = [];
			encoderLabel = "";
			encoder = ""
			connectionStat = {
					connectionStatType: "unknown",
					connectionLatency: 0,
					connectionVideoLatency: 0,
					connectionAudioLatency: 0,
					connectionAudioCodecName: "NA",
					connectionAudioBitrate: 0,
					connectionPacketsReceived: 0,
					connectionPacketsLost: 0,
					connectionBytesReceived: 0,
					connectionBytesSent: 0,
					connectionCodec: "unknown",
					connectionVideoDecoder: "unknown",
					connectionResolution: "",
					connectionFrameRate: 0,
					connectionVideoBitrate: 0,
					connectionAvailableBandwidth: 0
			};
			serverLatency = 0;
			scaleLocal = false;
			debug = false;
			playButtonElement = null;
			statusDisplayElement = null;
			displayModeButton = null;
			window.__ivncDisplayState = null;
			lastSentResolution = null;
			videoConnected = "";
			audioConnected = "";
			statWatchEnabled = false;
			if (statsLoopId) { clearInterval(statsLoopId); statsLoopId = null; }
			if (metricsLoopId) { clearInterval(metricsLoopId); metricsLoopId = null; }
			resetNetworkQuality('unknown');
			networkQualityBadge = null;
			appNotice?.destroy(); appNotice = null;
			fitNotice?.destroy(); fitNotice = null;
			desktopLauncher?.destroy(); desktopLauncher = null;
			appWindows?.destroy(); appWindows = null;
			appStreams?.destroy(); appStreams = null;
			cleanupGestureEvents(); cleanupGestureEvents = () => {};
			gestureController?.reset(); gestureController = null;
			if (!window.__IVNC_EMBED__) window.__ivncGestureNavigation = null;
			document.documentElement.classList.remove('ivnc-gesture-navigation');
			toolbarController?.destroy(); toolbarController = null;
			window._ipv4Element = null;
			terminalController.destroy();
			proxyController.destroy();
			consoleController.destroy();
			webrtc = null;
			input = null;
			useCssScaling = true;
		}
	}

	// Connection management page
	initRouter();
}
