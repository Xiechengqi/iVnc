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

/*eslint no-unused-vars: ["error", { "vars": "local" }]*/


/**
* @typedef {Object} WebRTCDemoSignaling
* @property {function} ondebug - Callback fired when a new debug message is set.
* @property {function} onstatus - Callback fired when a new status message is set.
* @property {function} onerror - Callback fired when an error occurs.
* @property {function} onice - Callback fired when a new ICE candidate is received.
* @property {function} onsdp - Callback fired when SDP is received.
* @property {function} connect - initiate connection to server.
* @property {function} disconnect - close connection to server.
*/
export class WebRTCDemoSignaling {
    /**
     * Interface to WebRTC demo signaling server.
     * Protocol: https://github.com/GStreamer/gstreamer/blob/main/subprojects/gst-examples/webrtc/signaling/Protocol.md
     *
     * @constructor
     * @param {URL} [server]
     *    The URL object of the signaling server to connect to, created with `new URL()`.
     *    Signaling implementation is here:
     *      https://github.com/GStreamer/gstreamer/tree/main/subprojects/gst-examples/webrtc/signaling
     */
    constructor(server) {
        /**
         * @private
         * @type {URL}
         */
        this._server = server;

        /**
         * @private
         * @type {number}
         */
        this.peer_id = 1;

        /**
         * @private
         * @type {WebSocket}
         */
        this._ws_conn = null;

        /**
         * @event
         * @type {function}
         */
        this.onstatus = null;

        /**
         * @event
         * @type {function}
         */
        this.onerror = null;

        /**
         * @type {function}
         */
        this.ondebug = null;

        /**
         * @event
         * @type {function}
         */
        this.onice = null;

        /**
         * @event
         * @type {function}
         */
        this.onsdp = null;

        /**
         * @event
         * @type {function}
         */
        this.onready = null;

        /**
         * @event
         * @type {function}
         */
        this.ondisconnect = null;

        /**
         * @type {string}
         */
        this.state = 'disconnected';

        this.currRes = null;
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
     * Sets a debug message.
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
     * Sets SDP
     *
     * @private
     * @param {String} message
     */
    _setSDP(sdp, inputMs) {
        if (this.onsdp !== null) {
            this.onsdp(sdp, inputMs);
        }
    }

    /**
     * Sets ICE
     *
     * @private
     * @param {RTCIceCandidate} icecandidate
     */
    _setICE(icecandidate) {
        if (this.onice !== null) {
            this.onice(icecandidate);
        }
    }

    /**
     * Fired whenever the signaling websocket is opened.
     * Sends the peer id to the signaling server.
     *
     * @private
     * @event
     */
    _onServerOpen() {
        this.state = 'connected';
        this._ws_conn.send(`HELLO ${this.peer_id}`);
        this._setupCall();

        // Start WebSocket keepalive to prevent TCP proxy idle timeout
        this._startKeepalive();
    }

    _setupCall() {
        this._setStatus("Initiating session with peer.");
        this._ws_conn.send(`SESSION 0`);
        // iVnc accepts the offer on this ordered socket without waiting
        // for the two compatibility acknowledgements.
        this.onready?.();
    }
    /**
     * Fired whenever a message is received from the signaling server.
     * Message types:
     *   HELLO: response from server indicating peer is registered.
     *   ERROR*: error messages from server.
     *   {"sdp": ...}: JSON SDP message
     *   {"ice": ...}: JSON ICE message
     *
     * @private
     * @event
     * @param {Event} event The event: https://developer.mozilla.org/en-US/docs/Web/API/MessageEvent
     */
    _onServerMessage(event) {
        this._setDebug("received signaling message");

        if (event.data === "HELLO" || event.data === "SESSION_OK") return;

        if (event.data.startsWith("ERROR")) {
            this._setError(event.data.slice(6));
            return;
        }

        // Attempt to parse JSON SDP or ICE message
        var msg;
        try {
            msg = JSON.parse(event.data);
        } catch (e) {
            if (e instanceof SyntaxError) {
                this._setError("error parsing message as JSON: " + event.data);
            } else {
                this._setError("failed to parse message: " + event.data);
            }
            return;
        }

        if (msg.ivnc_revoked) {
            window.__FORCE_DISCONNECTED__ = true;
            window.__ivncViewEnded = msg.reason || "revoked";
            window.dispatchEvent(new CustomEvent("ivnc-view-ended", {detail: window.__ivncViewEnded}));
        } else if (msg.sdp != null) {
            this._setSDP(new RTCSessionDescription(msg.sdp), msg.input_ms);
        } else if (msg.ice != null) {
            var icecandidate = new RTCIceCandidate(msg.ice);
            this._setICE(icecandidate);
        } else if (msg.type === 'pong' || msg.pong != null) {
            // Keepalive pong response — silently ignore
        } else {
            this._setError("unhandled JSON message: " + msg);
        }
    }

    // Neither a clean close nor a failed upgrade identifies a refusal.
    // Report a socket only once, even when error is followed by close.
    _onServerClose() {
        this.disconnect();
        if (!window.__ivncAuthRedirecting && !window.__FORCE_DISCONNECTED__) this.ondisconnect?.();
    }

    /**
     * Initiates the connection to the signaling server.
     * After this is called, a series of handshakes occurs between the signaling
     * server and the server (peer) to negotiate ICE candidates and media capabilities.
     */
    connect() {
        if (this._destroyed || window.__ivncAuthRedirecting || window.__FORCE_DISCONNECTED__) return;
        this.disconnect();
        this.state = 'connecting';
        this._setStatus("Connecting to server.");

        let socket;
        try {
            // Keep the socket in this view's browsing context.
            socket = window.__ivncRecovery?.openSocket(this._server, WebSocket) ?? new WebSocket(this._server);
        } catch { this._onServerClose(); return; }
        this._ws_conn = socket;

        // Bind event handlers.
        for (const [name, handler] of [['open', this._onServerOpen], ['error', this._onServerClose],
            ['message', this._onServerMessage], ['close', this._onServerClose]]) {
            socket.addEventListener(name, event => {
                if (!this._destroyed && this._ws_conn === socket) handler.call(this, event);
            });
        }
    }

    disconnect() {
        this._stopKeepalive();
        this.state = 'disconnected';
        const socket = this._ws_conn;
        this._ws_conn = null;
        socket?.close();
    }

    destroy() {
        this._destroyed = true;
        this.disconnect();
    }

    /**
     * Start periodic WebSocket ping to prevent TCP proxy idle timeout.
     * @private
     */
    _startKeepalive() {
        this._stopKeepalive();
        this._keepaliveInterval = setInterval(() => {
            if (this._ws_conn && this._ws_conn.readyState === WebSocket.OPEN) {
                try {
                    this._ws_conn.send('{"type":"ping","timestamp":' + Math.floor(Date.now() / 1000) + '}');
                } catch (e) {
                    // ignore send errors on closing socket
                }
            }
        }, 15000);
    }

    /**
     * Stop the WebSocket keepalive timer.
     * @private
     */
    _stopKeepalive() {
        if (this._keepaliveInterval) {
            clearInterval(this._keepaliveInterval);
            this._keepaliveInterval = null;
        }
    }

    /**
     * Send ICE candidate.
     *
     * @param {RTCIceCandidate} ice
     */
    sendICE(ice) {
        this._setDebug("sending ice candidate: " + JSON.stringify(ice));
        if (this.state === 'connected') this._ws_conn.send(JSON.stringify({ 'ice': ice }));
    }

    /**
     * Send local session description.
     *
     * @param {RTCSessionDescription} sdp
     */
    sendSDP(sdp) {
        this._setDebug("sending local SDP");
        if (this.state === 'connected') this._ws_conn.send(JSON.stringify({ 'sdp': sdp }));
    }
}
