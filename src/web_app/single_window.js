// Built into the WebKit top document. No IPC, site settings or native access.
// WebKit still decides navigation, redirects, downloads and form submission.
(() => {
    'use strict';
    if (window !== top || !/^https?:$/.test(location.protocol)) return;

    const open = window.open.bind(window);
    // Older 4.1 runtimes lack navigator.userActivation. Accept only a short
    // interval after trusted input there, never a scripted click on page load.
    let lastInput = -Infinity;
    if (!navigator.userActivation) {
        for (const type of ['click', 'keydown', 'pointerup']) {
            window.addEventListener(
                type,
                (event) => {
                    if (event.isTrusted) lastInput = performance.now();
                },
                true
            );
        }
    }
    const activated = () => navigator.userActivation?.isActive ?? performance.now() - lastInput < 1000;
    const baseTarget = () => document.querySelector('base[target]')?.getAttribute('target') || '';
    const newContext = (target) => {
        if (!target || /^_(self|parent|top)$/i.test(target)) return false;
        if (/^_(blank|new)$/i.test(target)) return true;
        if (target === window.name) return false;
        // A named frame can be a real part of a site's layout.
        return !Array.from(document.querySelectorAll('iframe[name],frame[name]')).some(
            (f) => f.name === target
        );
    };
    const address = (raw) => {
        try {
            const url = new URL(raw, document.baseURI);
            if (/^https?:$/.test(url.protocol) && !url.username && !url.password) return url.href;
        } catch {}
        return null;
    };
    // WebKitGTK can set window.opener to the window itself for open(...,
    // '_self'). Use a regular navigation instead, retaining referrer policy.
    function navigate(url, noReferrer = false, policy = '') {
        if (!noReferrer && !policy) return location.assign(url);
        const link = document.createElement('a');
        link.href = url;
        link.target = '_self';
        link.referrerPolicy = noReferrer ? 'no-referrer' : policy;
        if (noReferrer) link.rel = 'noreferrer';
        link.click();
    }

    // Only change the target for this activation. Let the site's handlers
    // cancel it, update href, or perform SPA routing without an extra load.
    function retarget(element, attribute) {
        const previous = element.getAttribute(attribute);
        if (!newContext(previous ?? baseTarget())) return;
        element.setAttribute(attribute, '_self');
        setTimeout(() => {
            if (element.getAttribute(attribute) !== '_self') return;
            if (previous === null) element.removeAttribute(attribute);
            else element.setAttribute(attribute, previous);
        }, 0);
    }

    const anchor = (event) => event.composedPath().find((n) => n.matches?.('a,area'));
    function linkTarget(link) {
        if (!link || link.hasAttribute('download')) return;
        const href = link.getAttribute('href');
        if (!href || address(href)) retarget(link, 'target');
    }
    window.addEventListener(
        'click',
        (event) => {
            if (event.defaultPrevented || (!event.isTrusted && !activated())) return;
            linkTarget(anchor(event));
        },
        true
    );
    // Sites also click anchors created off-document. That event never
    // reaches the capture listener, even during a real button press.
    const click = HTMLAnchorElement.prototype.click;
    HTMLAnchorElement.prototype.click = function () {
        if (!this.isConnected && activated()) linkTarget(this);
        return click.call(this);
    };

    // A modifier or middle button can ask for a new tab even on a _self
    // link. Run at the end of bubbling so cancelled clicks remain cancelled.
    function modified(event) {
        if (!event.isTrusted || event.defaultPrevented) return;
        const link = anchor(event);
        if (!link || !link.hasAttribute('href') || link.hasAttribute('download')) return;
        const url = address(link.getAttribute('href'));
        if (!url) return;
        event.preventDefault();
        navigate(url, link.relList.contains('noreferrer'), link.referrerPolicy);
    }
    window.addEventListener('click', (event) => {
        if (event.button === 0 && (event.ctrlKey || event.metaKey || event.shiftKey)) modified(event);
    });
    window.addEventListener('onauxclick' in window ? 'auxclick' : 'mouseup', (event) => {
        if (event.button === 1) modified(event);
    });

    // Keep WebKit's original submission, including the submitter, upload
    // stream, method, encoding and validation. form.submit() emits no event.
    function formTarget(form, button) {
        if (!activated()) return;
        const action = button?.hasAttribute('formaction') ? button.formAction : form.action;
        if (!address(action)) return;
        if (button?.hasAttribute('formtarget')) retarget(button, 'formtarget');
        else retarget(form, 'target');
    }
    window.addEventListener(
        'submit',
        (event) => {
            if (!event.defaultPrevented && event.target instanceof HTMLFormElement)
                formTarget(event.target, event.submitter);
        },
        true
    );
    const submit = HTMLFormElement.prototype.submit;
    HTMLFormElement.prototype.submit = function () {
        formTarget(this);
        return submit.call(this);
    };

    // Some sites first open a blank document, then assign an asynchronously
    // obtained URL. Offer a single-use destination without creating a frame
    // or handing the site a handle to the main window.
    let pending;
    window.addEventListener('pagehide', () => {
        pending = null;
    });
    function deferred(noReferrer) {
        const expires = performance.now() + 15000;
        const source = location.href;
        const handle = {
            get closed() {
                return pending !== handle || location.href !== source || performance.now() >= expires;
            },
            close() {
                if (pending === handle) pending = null;
            },
            focus() {},
            get location() {
                return destination;
            },
            set location(value) {
                go(value);
            },
        };
        const go = (value) => {
            if (handle.closed) return;
            handle.close();
            const url = address(value);
            if (url) navigate(url, noReferrer);
        };
        const destination = {
            assign: go,
            replace: go,
            set href(value) {
                go(value);
            },
        };
        pending = handle;
        return handle;
    }
    window.open = function (url, name, features) {
        if (!newContext(name || '_blank')) return open(url, name, features);
        if (!activated()) return null;
        pending = null;
        const noReferrer = /(?:^|[\s,])noreferrer(?:[\s,=]|$)/i.test(features);
        if (url === undefined || !String(url).trim() || /^about:blank(?:[?#]|$)/i.test(String(url).trim()))
            return deferred(noReferrer);
        const href = address(url);
        if (!href) return null;
        navigate(href, noReferrer);
        return noReferrer || /(?:^|[\s,])noopener(?:[\s,=]|$)/i.test(features) ? null : window;
    };
})();
