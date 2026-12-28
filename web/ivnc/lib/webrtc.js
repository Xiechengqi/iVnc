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

/*global GamepadManager, Input*/

/*eslint no-unused-vars: ["error", { "vars": "local" }]*/

import { Input } from "./input2.js?v=20";
import { base64ToString, Queue } from "./util.js?v=1";
import { addUplink, createUplink } from "./uplink.js";
import { prepareVideoOffer } from "../video-capabilities.mjs";
import { createVideoPlayback } from "../video-playback.mjs";
/**
 * @typedef {Object} WebRTCDemo
 * @property {function} ondebug - Callback fired when new debug message is set.
 * @property {function} onstatus - Callback fired when new status message is set.
 * @property {function} onerror - Callback fired when new error message is set.
 * @property {function} onconnectionstatechange - Callback fired when peer connection state changes.
 * @property {function} ondatachannelclose - Callback fired when data channel is closed.
 * @property {function} ondatachannelopen - Callback fired when data channel is opened.
 * @property {function} onplaystreamrequired - Callback fired when user interaction is required before playing the stream.
 * @property {function} onclipboardcontent - Callback fired when clipboard content from the remote host is received.
 * @property {function} getConnectionStats - Returns promise that resolves with connection stats.
 * @property {Objet} rtcPeerConfig - RTC configuration containing ICE servers and other connection properties.
 * @property {fucntion} sendDataChannelMessage - Send a message to the peer though the data channel.
 */
import { t } from "./i18n.js?v=1";

const LIB_I18N = {
    zh: { forcedDisconnect: "您已被管理员断开连接" },
    en: { forcedDisconnect: "You have been disconnected by an administrator." },
};

export class WebRTCDemo {
	/**
	 * Interface to WebRTC demo.
	 *
	 * @constructor
	 * @param {WebRTCDemoSignaling} [signaling]
	 *    Instance of WebRTCDemoSignaling used to communicate with signaling server.
	 * @param {Element} [element]
	 *    Element to attach stream to.
	 */
	constructor(signaling, element, peer_id) {
		/**
		 * @type {WebRTCDemoSignaling}
		 */
		this.signaling = signaling;

		/**
		 * @type {Element}
		 */
		this.element = element;

		/**
		 * @type {Element}
		 */
		this.peer_id = peer_id;

		/**
		 * @type {boolean}
		 */

		/**
		 * @type {Object}
		 */
		this.rtcPeerConfig = {
			"iceServers": [],
			"iceTransportPolicy": "all"
		};

		/**
		 * @type {RTCPeerConnection}
		 */
		this.peerConnection = null;

		/**
		 * @type {function}
		 */
		this.onstatus = null;

		/**
		 * @type {function}
		 */
		this.ondebug = null;

		/**
		 * @type {function}
		 */
		this.onerror = null;

		/**
		 * @type {function}
		 */
		this.onconnectionstatechange = null;

		/**
		 * @type {function}
		 */
		this.ondatachannelopen = null;

		/**
		 * @type {function}
		 */
		this.ondatachannelclose = null;

		/**
		 * @type {function}
		 */
		this.ongpustats = null;

		/**
		 * @type {function}
		 */
		this.onlatencymeasurement = null;

		/**
		 * @type {function}
		 */
		this.onplaystreamrequired = null;

		/**
		 * @type {function}
		 */
		this.onclipboardcontent = null;
		this.onclipboardformats = null;
		this.onclipboardmessage = null;

		/**
		 * @type {function}
		 */
		this.onsystemaction = null;

		/**
		 * @type {function}
		 */
		this.oncursorchange = null;
		this.ontextinputstate = null;
		this.ontextinputresult = null;

			/**
			* @type {Map}
			*/
		this.cursor_cache = new Map();

		/**
		 * @type {function}
		 */
		this.onsystemstats = null;

		// Bind signaling server callbacks.
		this.signaling.onsdp = this._onSDP.bind(this);
		this.signaling.onice = this._onSignalingICE.bind(this);
		this.signaling.onready = this._onReady.bind(this);

		/**
		 * @type {boolean}
		 */
		this._connected = false;

		/**
		 * @type {RTCDataChannel}
		 */
		this._send_channel = null;
		this.networkReport = null;

		/**
		 * @type {RTCDataChannel}
		 */
		this._aux_channel = null;

		/**
		 * @type {Input}
		 */
		this.input = null;

		/**
		 * @type {Array}
		 */
		this.clipboardcontent = [];
		this._clipboardEncodedLength = 0;

		/**
		 * @type {function}
		 */
		this.onserversettings = null;

		/**
		 * @type {function}
		 */
		this.ontaskbarupdate = null;
		this.onplaybackstatechange = null;
		this.playback = createVideoPlayback({
			video: element,
			onChange: state => {
				this.onplaybackstatechange?.(state);
				if (state.state === 'blocked') this.onplaystreamrequired?.();
			},
			getStats: () => this.getConnectionStats(),
			requestKeyframe: () => this.sendDataChannelMessage('_k'),
			diagnostic: details => console.debug('[video]', details),
		});
	}

	/**
	 * Sets status message.
	 *
	 * @private
	 * @param {String} message
	 */
	_setStatus(message) {
		if (this.onstatus !== null) {
			this.onstatus(message);
		}
	}

	/**
	 * Sets debug message.
	 *
	 * @private
	 * @param {String} message
	 */
	_setDebug(message) {
		if (this.ondebug !== null) {
			this.ondebug(message);
		}
	}

	/**
	 * Sets error message.
	 *
	 * @private
	 * @param {String} message
	 */
	_setError(message) {
		if (this.onerror !== null) {
			this.onerror(message);
		}
	}

	/**
	 * Sets connection state
	 * @param {String} state
	 */
	_setConnectionState(state) {
		if (this.onconnectionstatechange !== null) {
			this.onconnectionstatechange(state);
		}
	}

	/**
	 * Handles incoming ICE candidate from signaling server.
	 *
	 * @param {RTCIceCandidate} icecandidate
	 */
	_onSignalingICE(icecandidate) {
		this._setDebug("received ice candidate from signaling server: " + JSON.stringify(icecandidate));
		const peer = this.peerConnection;
		peer?.addIceCandidate(icecandidate).catch((e) => {
			if (peer === this.peerConnection) this._setError(e.message || e);
		});
	}

	/**
	 * Handler for ICE candidate received from peer connection.
	 * If ice is null, then all candidates have been received.
	 *
	 * @event
	 * @param {RTCPeerConnectionIceEvent} event - The event: https://developer.mozilla.org/en-US/docs/Web/API/RTCPeerConnectionIceEvent
	 */
	_onPeerICE(event) {
		if (event.target && event.target !== this.peerConnection) return;
		if (event.candidate === null) {
			this._setStatus("Completed ICE candidates from peer connection");
			return;
		}
		this.signaling.sendICE(event.candidate);
	}

	/**
	 * Called when the signaling server is ready (SESSION_OK).
	 * Creates an SDP offer and sends it to the server.
	 * With str0m ICE-lite, the browser initiates the offer.
	 */
	_onReady() {
		this._setDebug("Server ready, creating SDP offer");
		const peer = this.peerConnection;
		if (!peer || this._destroyed) return;
		peer.createOffer()
			.then(async (offer) => {
				if (offer.sdp.indexOf('multiopus') === -1) {
					if (!(/[^-]stereo=1[^\d]/gm.test(offer.sdp)) && (/[^-]useinbandfec=/gm.test(offer.sdp))) {
						console.log("Overriding WebRTC SDP to allow stereo audio");
						if (/[^-]stereo=\d+/gm.test(offer.sdp)) {
							offer.sdp = offer.sdp.replace(/stereo=\d+/gm, 'stereo=1');
						} else {
							offer.sdp = offer.sdp.replace('useinbandfec=', 'stereo=1;useinbandfec=');
						}
					}
					if (!(/[^-]minptime=10[^\d]/gm.test(offer.sdp)) && (/[^-]useinbandfec=/gm.test(offer.sdp))) {
						console.log("Overriding WebRTC SDP to allow low-latency audio packet");
						if (/[^-]minptime=\d+/gm.test(offer.sdp)) {
							offer.sdp = offer.sdp.replace(/minptime=\d+/gm, 'minptime=10');
						} else {
							offer.sdp = offer.sdp.replace('useinbandfec=', 'minptime=10;useinbandfec=');
						}
					}
				}
				const prepared = await prepareVideoOffer(offer);
				if (peer !== this.peerConnection) return;
				try {
					await peer.setLocalDescription(prepared);
				} catch (error) {
					// Some engines forbid changing a codec's native fmtp even
					// after a positive capability probe. Retain their native offer.
					if (prepared.sdp === offer.sdp) throw error;
					await peer.setLocalDescription(offer);
				}
			})
			.then(() => {
				if (peer !== this.peerConnection) return;
				this._setDebug("Sending SDP offer to server");
				this.signaling.sendSDP(peer.localDescription);
			})
			.catch((e) => {
				if (peer !== this.peerConnection || this.retryDownlink()) return;
				this.playback.fail('connection-error', e.message);
				this._setError("Error creating SDP offer: " + e.message);
			});
	}

	/**
	 * Handles incoming SDP from signaling server.
	 * With str0m ICE-lite, the server returns an answer to our offer.
	 *
	 * @param {RTCSessionDescription} sdp
	 */
	_onSDP(sdp) {
		const peer = this.peerConnection;
		if (!peer || this._destroyed) return;
		if (sdp.type === "answer") {
			// Rewrite ICE candidate IPs in the SDP answer to match the host
			// the browser actually connected to. This is needed when the server
			// is behind a TCP tunnel/proxy and advertises its internal IP.
			var rewrittenSdp = this._rewriteCandidateHost(sdp.sdp);
			var answer = new RTCSessionDescription({ type: "answer", sdp: rewrittenSdp });

			peer.setRemoteDescription(answer)
				.then(() => {
					this._setDebug("Remote SDP answer set successfully");
				})
				.catch((e) => {
					if (peer !== this.peerConnection || this.retryDownlink()) return;
					this.playback.fail('connection-error', e.message);
					this._setError("Error setting remote SDP answer: " + e.message);
				});
		} else if (sdp.type === "offer") {
			// Legacy fallback: server-initiated offer

			this.peerConnection.setRemoteDescription(sdp).then(() => {
				this._setDebug("received SDP offer, creating answer");
				this.peerConnection.createAnswer()
				.then((local_sdp) => {

					this.peerConnection.setLocalDescription(local_sdp).then(() => {
						this._setDebug("Sending SDP answer");
						this.signaling.sendSDP(this.peerConnection.localDescription);
					});
				}).catch(() => {
					this._setError("Error creating local SDP");
				});
			});
		} else {
			this._setError("Unexpected SDP type: " + sdp.type);
		}
	}

	/**
	 * Rewrite ICE candidate IPs in SDP to match the host the browser
	 * actually connected to. Needed when the server is behind a tunnel.
	 * @param {string} sdpText
	 * @returns {string}
	 */
	_rewriteCandidateHost(sdpText) {
		var host = window.location.hostname;
		if (!host) return sdpText;
		var port = window.location.port || (window.location.protocol === 'https:' ? '443' : '80');
		// Replace IP and port in a=candidate lines with the browser's host/port
		return sdpText.replace(
			/^(a=candidate:\S+ \d+ (?:tcp|TCP) \d+ )(\S+) (\d+)( typ host.*)/gm,
			'$1' + host + ' ' + port + '$4'
		);
	}

	/**
	 * Handles local description creation from createAnswer.
	 *
	 * @param {RTCSessionDescription} local_sdp
	 */
	_onLocalSDP(local_sdp) {
		this._setDebug("Created local SDP: " + JSON.stringify(local_sdp));
	}

	/**
	 * Handles incoming track event from peer connection.
	 *
	 * @param {Event} event - Track event: https://developer.mozilla.org/en-US/docs/Web/API/RTCTrackEvent
	 */
	_ontrack(event) {
		if (event.target && event.target !== this.peerConnection) return;
		this._setStatus("Received incoming " + event.track.kind + " stream from peer");
		if (!this.streams) this.streams = [];
		this.streams.push([event.track.kind, event.streams]);
		if (event.track.kind === "video") {
			// A stream-less track event is valid. Keep the video element free
			// of audio tracks so its autoplay permission is independent.
			this.playback.attach(new MediaStream([event.track]));
		} else if (event.track.kind === "audio") {
			this._setDebug("Audio track received, attaching to audio element");
			if (!this._audioElement) {
				this._audioElement = document.createElement('audio');
				this._audioElement.autoplay = true;
				// Start muted to comply with autoplay policy; unmute after user gesture
				this._audioElement.muted = this._audioMuted || !this._audioUnlocked;
				document.body.appendChild(this._audioElement);
			}
			this._audioElement.srcObject = new MediaStream([event.track]);
		}
	}

	/**
	 * Unmutes audio playback. Must be called after a user gesture (click/keypress)
	 * to comply with browser autoplay policy.
	 */
	unmuteAudio() {
		// Embedded views may be unlocked by the parent before the audio track arrives.
		this._audioUnlocked = true;
		if (this._audioElement && !this._audioMuted) {
			this._audioElement.muted = false;
			this._audioElement.play().catch((e) => {
				this._setDebug("Audio play failed: " + e.message);
			});
		}
	}

	setAudioMuted(muted) {
		this._audioMuted = muted;
		if (this._audioElement) this._audioElement.muted = muted || !this._audioUnlocked;
	}

	/**
	 * Handles incoming data channel events from the peer connection.
	 *
	 * @param {RTCdataChannelEvent} event
	 */
	_onPeerdDataChannel(event) {
		if (event.target && event.target !== this.peerConnection) return;
		this._setStatus("Peer data channel created: " + event.channel.label);

		// Bind the data channel event handlers.
		this._send_channel = event.channel;
		this._send_channel.onmessage = this._onPeerDataChannelMessage.bind(this);
		const channel = this._send_channel;

		let openFired = false;
		const fireOpen = () => {
			if (this._send_channel === channel && !openFired && this.ondatachannelopen !== null) {
				openFired = true;
				this.ondatachannelopen();
			}
		};

		this._send_channel.onopen = fireOpen;
		this._send_channel.onclose = () => {
			if (this._send_channel !== channel) return;
			this.uplink?.close();
			this.ondatachannelclose?.();
		};
		this._send_channel.onerror = () => {
			if (this._send_channel !== channel) return;
			this._setError("Unexpected error, data channel closed")
		}

		// If the channel is already open, fire the open callback immediately.
		// This happens when the server creates the data channel before the
		// browser's ondatachannel event fires.
		if (this._send_channel.readyState === 'open') {
			fireOpen();
		}
	}

	/**
	 * Handles messages from the peer data channel.
	 *
	 * @param {MessageEvent} event
	 */
	_onPeerDataChannelMessage(event) {
		// A closed peer may still have queued callbacks after reconnect.
		if (event.target && event.target !== this._send_channel) return;
		// Convert binary data to string if needed
		var rawData;
		if (typeof event.data === 'string') {
			rawData = event.data;
		} else if (event.data instanceof ArrayBuffer) {
			rawData = new TextDecoder().decode(event.data);
		} else if (event.data instanceof Blob) {
			// Blob needs async reading; skip for now
			return;
		} else {
			return;
		}

		// Parse message: try JSON first, then comma-separated "type,json" format
		var msg;
		try {
			msg = JSON.parse(rawData);
		} catch (e) {
			// Try comma-separated format: "type,{json}" or "type,data"
			var commaIdx = rawData.indexOf(",");
			if (commaIdx > 0) {
				var msgType = rawData.substring(0, commaIdx);
				var msgPayload = rawData.substring(commaIdx + 1);
				try {
					msg = { type: msgType, data: JSON.parse(msgPayload) };
				} catch (e2) {
					msg = { type: msgType, data: msgPayload };
				}
			} else {
				msg = { type: rawData, data: null };
			}
		}

		if (msg.type === 'probe') {
			if (Number.isInteger(msg.data) && msg.data >= 0 && msg.data <= 0xffffffff) {
				this.sendDataChannelMessage(`_echo,${msg.data}`);
			}
		} else if (msg.type === 'network') {
			this.networkReport = msg.data;
		} else if (msg.type === 'uplink') {
			this.uplink?.message(msg.data);
		} else if (msg.type === 'clipboard_caps' || msg.type === 'paste_ack' || msg.type === 'clipboard_status') {
			this.onclipboardmessage?.(msg.type, msg.data);
		} else if (msg.type === 'pipeline') {
			this._setStatus(msg.data.status);
		} else if (msg.type === 'gpu_stats') {
			if (this.ongpustats !== null) {
					this.ongpustats(msg.data);
			}
		} else if (msg.type === 'clipboard') {
			if (msg.data !== null && this.onclipboardcontent !== null) {
				var text = base64ToString(typeof msg.data === 'string' ? msg.data : msg.data.content || '');
				this._setDebug("received clipboard contents, length: " + text.length);
				this.onclipboardcontent(text, typeof msg.data === 'object' ? msg.data : null);
			}
		} else if (msg.type === 'clipboard_start') {
			// Start of chunked clipboard transfer
			this.clipboardcontent.length = 0;
			this._clipboardEncodedLength = 0;
			this._clipboardMetadata = typeof msg.data === 'object' ? msg.data : null;
		} else if (msg.type === 'clipboard_data') {
			// Chunk of clipboard data (base64)
			if (msg.data !== null) {
				const chunk = typeof msg.data === 'string' ? msg.data : '';
				if (this._clipboardEncodedLength >= 0) {
					this._clipboardEncodedLength += chunk.length;
					if (this._clipboardEncodedLength > Math.ceil(16 * 1024 * 1024 / 3) * 4) {
						this.clipboardcontent.length = 0;
						this._clipboardEncodedLength = -1;
					} else this.clipboardcontent.push(chunk);
				}
			}
		} else if (msg.type === 'clipboard_finish') {
			// End of chunked clipboard transfer
			try {
				if (this._clipboardEncodedLength < 0) throw Error('clipboard limit');
				if (Array.isArray(this._clipboardMetadata?.formats)) {
					const specs = this._clipboardMetadata.formats, seen = new Set();
					if (!specs.length || specs.length > 3) throw Error('invalid clipboard formats');
					const raw = atob(this.clipboardcontent.join(''));
					if (raw.length > 16 * 1024 * 1024) throw Error('clipboard limit');
					const bytes = Uint8Array.from(raw, c => c.charCodeAt(0));
					let offset = 0;
					const records = specs.map(f => {
						if (!f || !['text/plain', 'text/html', 'image/png'].includes(f.mime) || seen.has(f.mime)
							|| !Number.isSafeInteger(f.size) || f.size < 0 || offset + f.size > bytes.length) throw Error('invalid clipboard format');
						seen.add(f.mime);
						const data = bytes.slice(offset, offset + f.size); offset += f.size;
						return { mime: f.mime, data };
					});
					if (offset !== bytes.length) throw Error('clipboard size mismatch');
					this.onclipboardformats?.(records, this._clipboardMetadata);
				} else {
					const text = base64ToString(this.clipboardcontent.join(''));
					this.onclipboardcontent?.(text, this._clipboardMetadata);
				}
			} catch (e) { this._setDebug('invalid clipboard: ' + e.message); }
			this.clipboardcontent.length = 0;
			this._clipboardEncodedLength = 0;
			this._clipboardMetadata = null;
		} else if (msg.type === 'clipboard_binary') {
			// Binary clipboard: clipboard_binary,mime,base64
			this._setDebug("received binary clipboard");
		} else if (msg.type.startsWith('clipboard-msg')) {
			// Legacy format: clipboard-msg / clipboard-msg-end
			if (msg.type === "clipboard-msg-end") {
				if (msg.data !== null) this.clipboardcontent.push(msg.data.content);
				var text = base64ToString(this.clipboardcontent.join(''));
				this._setDebug("received clipboard contents, length: " + text.length);
				if (this.onclipboardcontent !== null) {
					this.onclipboardcontent(text);
				}
				this.clipboardcontent.length = 0;
			} else {
				if (msg.data !== null) this.clipboardcontent.push(msg.data.content);
			}
		} else if (msg.type === 'ipv4') {
			if (msg.data !== null && typeof window.updateIPv4Display === 'function') {
				window.updateIPv4Display(msg.data);
			}
		} else if (msg.type === 'cursor') {
			if (this.oncursorchange !== null && msg.data !== null) {
				let cursorData = {
					curdata: msg.data.curdata,
					hotx: msg.data.hotx,
					hoty: msg.data.hoty,
					handle: msg.data.handle,
					x: msg.data.x,
					y: msg.data.y,
				};
				if (msg.data.override) cursorData.override = msg.data.override;
				this.oncursorchange(cursorData);
			}
		} else if (msg.type === 'force_disconnect') {
			// Server is forcing disconnect - prevent auto-reconnect
			window.__FORCE_DISCONNECTED__ = true;
			this._setStatus(t(LIB_I18N, "forcedDisconnect"));
		} else if (msg.type === 'system') {
			if (msg.data !== null && msg.data.action !== undefined) {
				if (msg.data.action !== 'bitrate') {
					this._setDebug("received system msg, action: " + msg.data.action);
					if (this.onsystemaction !== null) {
						this.onsystemaction(msg.data.action);
					}
				}
			}
		} else if (msg.type === 'stats' || msg.type === 'system_stats') {
			this._setDebug("received system stats");
			if (this.onsystemstats !== null) {
				this.onsystemstats(msg.data);
			}
		} else if (msg.type === 'ping') {
			this._setDebug("received server ping");
			this.sendDataChannelMessage("pong," + new Date().getTime() / 1000);
		} else if (msg.type === 'latency_measurement') {
			if (this.onlatencymeasurement !== null) {
				this.onlatencymeasurement(msg.data.latency_ms);
			}
		} else if (msg.type === 'display') {
			this.ondisplaystate?.(msg.data);
		} else if (msg.type === 'input_capabilities') {
			this.oninputcapabilities?.(msg.data);
		} else if (msg.type === 'text_input') {
			this.ontextinputstate?.(msg.data);
		} else if (msg.type === 'text_input_result') {
			this.ontextinputresult?.(msg.data);
		} else if (msg.type === 'server_settings') {
			if (this.onserversettings !== null) {
				this.onserversettings(msg.data);
			}
		} else if (msg.type === 'taskbar') {
			if (this.ontaskbarupdate !== null && msg.data !== null) {
				this.ontaskbarupdate(msg.data);
			}
		} else if (msg.type === 'window_state') {
			this._setDebug("received window state: " + JSON.stringify(msg.data));
		} else {
			this._setDebug("Unhandled message type: " + msg.type);
		}
	}

	/**
	 * Handler for peer connection state change.
	 * Possible values for state:
	 *   connected
	 *   disconnected
	 *   failed
	 *   closed
	 * @param {String} state
	 */
	_handleConnectionStateChange(state) {
		switch (state) {
			case "connected":
				this._setStatus("Connection complete");
				this._connected = true;
				break;

			case "disconnected":
				this._setError("Peer connection disconnected");
				this._connected = false;
				// A transient ICE disconnect can recover with the existing
				// stream and DataChannel. A failed peer is reset by the owner.
				break;

			case "failed":
				this._setError("Peer connection failed");
				this._connected = false;
				break;
			default:
		}
	}

	/**
	 * Sends message to peer data channel.
	 *
	 * @param {String} message
	 */
	sendDataChannelMessage(message) {
		if (this._send_channel !== null && this._send_channel.readyState === 'open') {
			this._send_channel.send(message);
			return true;
		} else {
			this._setError("attempt to send data channel message before channel was open.");
			return false;
		}
	}

	/**
	 * Creates a dynamic auxiliary data channel.
	 * Returns true if created, else false.
	 * @returns {boolean}
	 */
	createAuxDataChannel() {
		if (this._aux_channel === null) {
			this._aux_channel = this.peerConnection.createDataChannel("data", {
				// Data channels defaults to 'ordered' and not 'negotiated'
				// explicitly mentioned for readability
				ordered: true,
				negotiated: false,
			});
			const channel = this._aux_channel;
			this._aux_channel.onopen = () => {
				if (this._aux_channel !== channel) return;
				this._setStatus("An auxiliary data channel opened up");
				// A theoretical buffer threshold to not overflow the browser impl buffer limit
				this._aux_channel.bufferedAmountLowThreshold = 10 * 1024 * 1024;
			}
			this._aux_channel.onmessage = (msg) => {
				this._setDebug("Received msg from auxiliary data channel: ", msg);
			}
			this._aux_channel.onerror = (err) => {
				if (this._aux_channel !== channel) return;
				this._aux_channel = null;
				this._setError("Auxiliary data channel error: " + (err.message || err));
			}
			this._aux_channel.onclose = () => {
				if (this._aux_channel !== channel) return;
				this._aux_channel = null;
				this._setStatus("Gracefully closed the auxiliary data channel");
			}
			return true;
		}
		return false;
	}

	/**
	 * Waits for the Auxiliary data channel to open
	 * @returns {Promise}
	 */
	waitForAuxChannelOpen(timeout = 5000) {
		return new Promise((resolve, reject) => {
			const start = Date.now();
			const check = () => {
				if (this._aux_channel !== null && this._aux_channel.readyState === 'open') {
					return resolve();
				}
				if (Date.now() - start > timeout) {
					return reject(new Error('Timeout: Auxiliary data channel did not open'));
				}
				setTimeout(check, 50);
			};
			check();
		});
	}

	/**
	 * Sends data to peer data channel
	 * @param {ArrayBuffer} data
	 */
	sendAuxChannelData(data) {
		if (this._aux_channel !== null && this._aux_channel.readyState === 'open') {
			try {
				this._aux_channel.send(data);
				return true;
			} catch (err) {
				this._setError("Failed to send on auxiliary data channel: ", err);
				return false;
			}
		} else {
			console.warn("Auxiliary data channel closed or uninitialized");
			return false;
		}
	}

	/**
	 * Closes the auxiliary data channel
	 */
	closeAuxDataChannel() {
		if (this._aux_channel !== null && this._aux_channel.readyState === 'open') {
			this._aux_channel.close();
			console.log("Closing aux data channel");
		} else {
			console.warn("Aux data channel does not exist, or already closed");
		}
	}

	/**
	 * Returns true if Auxiliary data channel buffer reached the set threshold, else false.
	 * Based on the return value, the caller can slow down the data push rate to the channel.
	 * @returns {boolean}
	 */
	isAuxBufferNearThreshold() {
		if (this._aux_channel === null || this._aux_channel.readyState !== 'open') {
			console.warn("Auxiliary data channel does not exist");
			return false;
		} else {
			let threshold = this._aux_channel.bufferedAmount / this._aux_channel.bufferedAmountLowThreshold;
			if (threshold >= 0.9) {
				this._setDebug(`Auxiliary data channel buffer reached ${Math.trunc(threshold*100)}% threshold`);
				return true;
			}
		}
		return false;
	}

	/**
	 * Waits for the Auxiliary data channel buffer to drain.
	 * @param {number} optional optional timeout in ms (if omitted, waits until drained)
	 * @returns {Promise} - Resolves when the auxiliary data channel buffer is drained.
	 */
	awaitForAuxBufferToDrain(timeoutMs) {
		const pollInterval = 50;
		const start = Date.now();

		return new Promise((resolve, reject) => {
			if (this._aux_channel === null) {
				resolve();
				return;
			}

		// Check the buffer status periodically
		let lastLoggedAmount = -1;
		const check = () => {
			if (this._aux_channel && this._aux_channel.bufferedAmount === 0) {
				console.log("Auxiliary data channel buffer drained");
				resolve();
				return;
			}
			// Log buffer amount every 5 seconds
			const currentAmount = this._aux_channel ? this._aux_channel.bufferedAmount : 0;
			const elapsed = Date.now() - start;
			if (elapsed % 5000 < pollInterval && currentAmount !== lastLoggedAmount) {
				console.log(`[Buffer] Still waiting... bufferedAmount: ${currentAmount} bytes, elapsed: ${Math.round(elapsed/1000)}s`);
				lastLoggedAmount = currentAmount;
			}
			if (typeof timeoutMs === 'number' && elapsed >= timeoutMs) {
				console.error(`[Buffer] Timeout after ${Math.round(elapsed/1000)}s, bufferedAmount: ${currentAmount} bytes`);
				reject(new Error("Timeout waiting for aux data channel buffer to drain"));
				return;
			}
			setTimeout(check, pollInterval);
		};
			check();
		});
	}

	/**
	 * Gets connection stats. returns new promise.
	 */
	getConnectionStats() {
		var pc = this.peerConnection;
		var connectionDetails = {
			// General connection stats
			general: {
				bytesReceived: 0, // from transport or candidate-pair
				bytesSent: 0, // from transport or candidate-pair
				connectionType: "NA", // from candidate-pair => remote-candidate
				currentRoundTripTime: null, // from candidate-pair
				availableReceiveBandwidth: 0, // from candidate-pair
			},

			// Video stats
			video: {
				bytesReceived: 0, //from incoming-rtp
				decoder: "NA", // from incoming-rtp
				framesReceived: null,
				framesDecoded: null,
				keyFramesDecoded: null,
				codecParameters: '',
				payloadType: null,
				frameHeight: 0, // from incoming-rtp
				frameWidth: 0, // from incoming-rtp
				framesPerSecond: 0, // from incoming-rtp
				packetsReceived: 0, // from incoming-rtp
				packetsLost: 0, // from incoming-rtp
				codecName: "NA", // from incoming-rtp => codec
				jitterBufferDelay: 0, // from incoming-rtp.jitterBufferDelay
				jitterBufferEmittedCount: 0, // from incoming-rtp.jitterBufferEmittedCount
			},

			// Audio stats
			audio: {
				bytesReceived: 0, // from incoming-rtp
				packetsReceived: 0, // from incoming-rtp
				packetsLost: 0, // from incoming-rtp
				codecName: "NA", // from incoming-rtp => codec
				jitterBufferDelay: 0, // from incoming-rtp.jitterBufferDelay
				jitterBufferEmittedCount: 0, // from incoming-rtp.jitterBufferEmittedCount
			},

			// DataChannel stats
			data: {
				bytesReceived: 0, // from data-channel
				bytesSent: 0, // from data-channel
				messagesReceived: 0, // from data-channel
				messagesSent: 0, // from data-channel
			}
		};

		return new Promise(function (resolve, reject) {
			// Statistics API:
			// https://developer.mozilla.org/en-US/docs/Web/API/WebRTC_Statistics_API
			pc.getStats().then((stats) => {
				var reports = {
					transports: {},
					candidatePairs: {},
					selectedCandidatePairId: null,
					remoteCandidates: {},
					localCandidates: {},
					codecs: {},
					videoRTP: null,
					videoTrack: null,
					audioRTP: null,
					audioTrack: null,
					dataChannel: null,
				};

				var allReports = [];

				stats.forEach((report) => {
					allReports.push(report);
					if (report.type === "transport") {
						reports.transports[report.id] = report;
					} else if (report.type === "candidate-pair") {
						reports.candidatePairs[report.id] = report;
						if (report.selected === true) {
							reports.selectedCandidatePairId = report.id;
						}
					} else if (report.type === "inbound-rtp") {
						// Audio or video stat
						// https://w3c.github.io/webrtc-stats/#streamstats-dict*
						if (report.kind === "video") {
							reports.videoRTP = report;
						} else if (report.kind === "audio") {
							reports.audioRTP = report;
						}
					} else if (report.type === "track") {
						// Audio or video track
						// https://w3c.github.io/webrtc-stats/#dom-rtcinboundrtpstreamstats-slicount
						if (report.kind === "video") {
							reports.videoTrack = report;
						} else if (report.kind === "audio") {
							reports.audioTrack = report;
						}
					} else if (report.type === "data-channel") {
						reports.dataChannel = report;
					} else if (report.type === "remote-candidate") {
						reports.remoteCandidates[report.id] = report;
					} else if (report.type === "local-candidate") {
						reports.localCandidates[report.id] = report;
					} else if (report.type === "codec") {
						reports.codecs[report.id] = report;
					}
				});

				// Extract video related stats.
				var videoRTP = reports.videoRTP;
				if (videoRTP !== null) {
					connectionDetails.video.bytesReceived = videoRTP.bytesReceived;
					// Recent WebRTC specs only expose decoderImplementation with media context capturing state
					connectionDetails.video.decoder = videoRTP.decoderImplementation || "unknown";
					connectionDetails.video.frameHeight = videoRTP.frameHeight;
					connectionDetails.video.frameWidth = videoRTP.frameWidth;
					connectionDetails.video.framesPerSecond = videoRTP.framesPerSecond;
					connectionDetails.video.framesReceived = videoRTP.framesReceived ?? null;
					connectionDetails.video.framesDecoded = videoRTP.framesDecoded ?? null;
					connectionDetails.video.keyFramesDecoded = videoRTP.keyFramesDecoded ?? null;
					connectionDetails.video.packetsReceived = videoRTP.packetsReceived;
					connectionDetails.video.packetsLost = videoRTP.packetsLost;

					// Extract video codec from found codecs.
					var codec = reports.codecs[videoRTP.codecId];
					if (codec !== undefined) {
						connectionDetails.video.codecName = codec.mimeType.split("/")[1].toUpperCase();
						connectionDetails.video.codecParameters = codec.sdpFmtpLine || '';
						connectionDetails.video.payloadType = codec.payloadType;
					}
				}

				// Extract audio related stats.
				var audioRTP = reports.audioRTP;
				if (audioRTP !== null) {
					connectionDetails.audio.bytesReceived = audioRTP.bytesReceived;
					connectionDetails.audio.packetsReceived = audioRTP.packetsReceived;
					connectionDetails.audio.packetsLost = audioRTP.packetsLost;

					// Extract audio codec from found codecs.
					var codec = reports.codecs[audioRTP.codecId];
					if (codec !== undefined) {
						connectionDetails.audio.codecName = codec.mimeType.split("/")[1].toUpperCase();
					}
				}

				var dataChannel = reports.dataChannel;
				if (dataChannel !== null) {
					connectionDetails.data.bytesReceived = dataChannel.bytesReceived;
					connectionDetails.data.bytesSent = dataChannel.bytesSent;
					connectionDetails.data.messagesReceived = dataChannel.messagesReceived;
					connectionDetails.data.messagesSent =  dataChannel.messagesSent;
				}

				// Extract transport stats (RTCTransportStats.selectedCandidatePairId or RTCIceCandidatePairStats.selected)
				if (Object.keys(reports.transports).length > 0) {
					var transport = reports.transports[Object.keys(reports.transports)[0]];
					connectionDetails.general.bytesReceived = transport.bytesReceived;
					connectionDetails.general.bytesSent = transport.bytesSent;
					reports.selectedCandidatePairId = transport.selectedCandidatePairId;
				} else if (reports.selectedCandidatePairId !== null) {
					connectionDetails.general.bytesReceived = reports.candidatePairs[reports.selectedCandidatePairId].bytesReceived;
					connectionDetails.general.bytesSent = reports.candidatePairs[reports.selectedCandidatePairId].bytesSent;
				}

				// Get the connection-pair
				if (reports.selectedCandidatePairId !== null) {
					var candidatePair = reports.candidatePairs[reports.selectedCandidatePairId];
					if (candidatePair !== undefined) {
						if (candidatePair.availableIncomingBitrate !== undefined) {
							connectionDetails.general.availableReceiveBandwidth = candidatePair.availableIncomingBitrate;
						}
						if (candidatePair.currentRoundTripTime !== undefined) {
							connectionDetails.general.currentRoundTripTime = candidatePair.currentRoundTripTime;
						}
						var remoteCandidate = reports.remoteCandidates[candidatePair.remoteCandidateId];
						var localCandidate = reports.localCandidates[candidatePair.localCandidateId];
						if (localCandidate !== undefined && localCandidate.candidateType === 'relay') {
							connectionDetails.general.connectionType = 'relay';
						} else if (remoteCandidate !== undefined) {
							connectionDetails.general.connectionType = remoteCandidate.candidateType;
						}
					}
				}

				// Compute total packets received and lost
				connectionDetails.general.packetsReceived = connectionDetails.video.packetsReceived + connectionDetails.audio.packetsReceived;
				connectionDetails.general.packetsLost = connectionDetails.video.packetsLost + connectionDetails.audio.packetsLost;

				// Compute jitter buffer delay for video
				if (reports.videoRTP !== null) {
					connectionDetails.video.jitterBufferDelay = reports.videoRTP.jitterBufferDelay;
					connectionDetails.video.jitterBufferEmittedCount = reports.videoRTP.jitterBufferEmittedCount;
				}

				// Compute jitter buffer delay for audio
				if (reports.audioRTP !== null) {
					connectionDetails.audio.jitterBufferDelay = reports.audioRTP.jitterBufferDelay;
					connectionDetails.audio.jitterBufferEmittedCount = reports.audioRTP.jitterBufferEmittedCount;
				}

				// DEBUG
				connectionDetails.reports = reports;
				connectionDetails.allReports = allReports;

				resolve(connectionDetails);
			}).catch( (e) => reject(e));
		});
	}

	/**
	 * Starts playing the stream.
	 * Note that this must be called after some DOM interaction has already occured.
	 * Chrome does not allow auto playing of videos without first having a DOM interaction.
	 */
	// [START playStream]
	playStream() {
		return this.playback.play();
	}
	// [END playStream]

	/**
	 * Attach or detach a microphone/camera MediaStreamTrack on the uplink
	 * transceiver. `track` may be null to stop sending; no renegotiation is
	 * needed either way. Resolves true when the track is in place.
	 */
	async setUplinkTrack(kind, track) {
		const transceiver = this._uplinkSenders?.[kind];
		if (track && !this.uplink?.available(kind)) return false;
		if (!transceiver || this._destroyed || !this.peerConnection) return false;
		try {
			await transceiver.sender.replaceTrack(track || null);
			return transceiver === this._uplinkSenders?.[kind] && transceiver.sender.track === track;
		} catch (error) {
			console.warn('uplink replaceTrack failed', error);
			return false;
		}
	}

	retryDownlink() {
		if (this._destroyed || this._downlinkOnly || !Object.keys(this._uplinkSenders || {}).length
			|| this.peerConnection?.remoteDescription) return false;
		this._downlinkOnly = true;
		this.reset();
		return true;
	}

	/**
	 * Initiate connection to signaling server.
	 */
	connect() {
		if (this._destroyed) return;
		if (typeof RTCPeerConnection !== 'function') {
			this.playback.fail('unsupported', 'RTCPeerConnection unavailable');
			this._setError('WebRTC is unavailable in this browser or context');
			return;
		}
		// Create the peer connection object and bind callbacks.
		try { this.peerConnection = new RTCPeerConnection(this.rtcPeerConfig); }
		catch (error) {
			this.playback.fail('unsupported', error.message);
			this._setError(error.message);
			return;
		}

		// Add transceivers so the browser offer includes m-lines.
		// Server is send-only for media; browser is receive-only.
		this.peerConnection.addTransceiver('video', { direction: 'recvonly' });
		this.peerConnection.addTransceiver('audio', { direction: 'recvonly' });

		// Unknown/older sources get exactly the original two media sections.
		this._uplinkSenders = {};
		if (!this._downlinkOnly && globalThis.__IVNC_UPLINK__?.v === 1) {
			try {
				this._uplinkSenders = addUplink(this.peerConnection, globalThis.__IVNC_UPLINK__);
			} catch (_) {
				this.peerConnection.close();
				this._downlinkOnly = true;
				return this.connect();
			}
		}

		// Create the data channel from the browser side so it appears in the offer.
		// The server will accept it via str0m's ChannelOpen event.
		this._send_channel = this.peerConnection.createDataChannel("input", { ordered: true });
		this._send_channel.onmessage = this._onPeerDataChannelMessage.bind(this);
		const channel = this._send_channel;
		this.uplink = createUplink(this, channel, this._uplinkSenders);
		let openFired = false;
		const fireOpen = () => {
			if (this._send_channel === channel && !openFired && this.ondatachannelopen !== null) {
				openFired = true;
				this.ondatachannelopen();
			}
		};
		this._send_channel.onopen = fireOpen;
		this._send_channel.onclose = () => {
			if (this._send_channel !== channel) return;
			this.uplink?.close();
			this.ondatachannelclose?.();
		};
		this._send_channel.onerror = () => {
			if (this._send_channel !== channel) return;
			this._setError("Unexpected error, data channel closed");
		};

		this.peerConnection.ontrack = this._ontrack.bind(this);
		this.peerConnection.onicecandidate = this._onPeerICE.bind(this);
		// Keep ondatachannel for server-initiated channels (e.g. auxiliary)
		this.peerConnection.ondatachannel = this._onPeerdDataChannel.bind(this);

		const peer = this.peerConnection;
		this.peerConnection.onconnectionstatechange = () => {
			if (this.peerConnection !== peer) return;
			if (['disconnected', 'failed', 'closed'].includes(peer.connectionState)) this.uplink?.close();
			if (peer.connectionState === 'connected' && this.uplink?.closed && channel.readyState === 'open') {
				this.uplink = createUplink(this, channel, this._uplinkSenders);
				this.onuplinkchange?.();
			}
			this.playback.connection(peer.connectionState);
			// Local event handling.
			this._handleConnectionStateChange(this.peerConnection.connectionState);

			// Pass state to event listeners.
			this._setConnectionState(this.peerConnection.connectionState);
		};

		this.signaling.peer_id = this.peer_id;
		this.signaling.connect();
	}

	/**
	 * Attempts to reset the webrtc connection by:
	 *   1. Closing the data channel gracefully.
	 *   2. Closing the RTC Peer Connection gracefully.
	 *   3. Reconnecting to the signaling server.
	 */
	reset() {
		if (this._destroyed) return;
		clearTimeout(this._reconnectTimer);
		this.uplink?.close();
		this.playback.reset();
		// Clear cursor cache.
		this.cursor_cache = new Map();

		const peer = this.peerConnection;
		const signalState = peer?.signalingState || "stable";
		const channel = this._send_channel;
		this.ondatachannelclose?.();
		this._send_channel = null;
		this.networkReport = null;
		this.clipboardcontent.length = 0;
		this._clipboardEncodedLength = 0;
		this._clipboardMetadata = null;
		if (channel) channel.close();
		if (this._aux_channel) { this._aux_channel.close(); this._aux_channel = null; }
		this.peerConnection = null;
		if (peer) peer.close();
		if (this._audioElement) this._audioElement.srcObject = null;
		if (signalState !== "stable") {
			this._reconnectTimer = setTimeout(() => {
				this.connect();
			}, 3000);
		} else {
			this.connect();
		}
	}

	destroy() {
		this._destroyed = true;
		clearTimeout(this._reconnectTimer);
		this.uplink?.close();
		this.playback.destroy();
		const peer = this.peerConnection;
		const channel = this._send_channel, auxiliary = this._aux_channel;
		this.peerConnection = null;
		this._send_channel = null; this._aux_channel = null;
		channel?.close(); auxiliary?.close();
		peer?.close();
		if (this._audioElement) this._audioElement.srcObject = null;
		this._audioElement?.remove(); this._audioElement = null;
		this.signaling.ondisconnect = null;
		if (this.signaling.destroy) this.signaling.destroy();
		else this.signaling.disconnect();
	}
}
