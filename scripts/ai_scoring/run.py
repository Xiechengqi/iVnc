#!/usr/bin/env python3
"""Run the offline AI-operation scoring tasks against one or two release binaries."""
import argparse
import base64
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import ctypes
import hashlib
from http import HTTPStatus
import json
import os
from pathlib import Path
import re
import secrets
import select
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import isolation
import scripted as scripted_mod
import tasks as task_mod
from evidence import Evidence, correlate
from instance import (H, W, Control, Instance, Pair, TabBrowser, WSError, alignment, first_token,
                      fixture_events, jwrite, now, waitfor)
from score import model_identity

PAGE_HTML = (HERE / 'pages.html').read_text()
SERVICE_STATUSES = {408, 409, 429, *range(500, 600)}
SERVICE_DETAILS = {s.phrase.lower() for s in HTTPStatus if s in SERVICE_STATUSES} | {
    'first response byte timed out', 'response stream idle timeout',
    'response stream ended early', 'request blocked', 'request blocked.', 'operation timed out',
    'connection closed before message completed', 'connection reset by peer (os error 104)',
    'broken pipe (os error 32)',
}


def now_wall():
    return time.time()


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def coordinate_choice(detail, current):
    """The settings-page rule: another unit needs at least two more hits."""
    if not isinstance(detail, dict):
        return current
    suggested = detail.get('suggested')
    if suggested not in ('image_pixels', 'normalized') or suggested == current:
        return current
    try:
        other = int((detail.get(suggested) or {}).get('hits'))
        mine = int((detail.get(current) or {}).get('hits'))
    except (TypeError, ValueError):
        return current
    return suggested if other >= mine + 2 else current


def service_failure(view, statuses=()):
    """Retry only known transport failures, blocks and transient HTTP errors."""
    if view.get('state') != 'paused' or view.get('reason') != 'error':
        return False
    # The engine can recover within a turn. Only the final selected attempt can explain
    # the pause, and its HTTP error body may contain arbitrary service text.
    try:
        status = int(statuses[-1]) if statuses else None
    except (ValueError, TypeError):
        status = None
    detail = (view.get('detail') or '').strip().lower()
    return (status in SERVICE_STATUSES or detail in SERVICE_DETAILS or
            detail.startswith(('invalid prompt: your prompt was flagged as potentially violating our usage policy.',
                               'cannot connect:', 'response stream interrupted:',
                               'response body interrupted:')))


def trial_outcome(view, statuses, passed, capped, explained=False):
    if capped:
        return 'harness'
    if service_failure(view, statuses):
        return 'service'
    if view.get('state') == 'paused' and view.get('reason') in ('error', 'stuck') and not explained:
        return 'failure'
    return 'success' if passed else 'failure'


def limit_decision(count, limit):
    return count >= limit


def retry_decision(outcome, capped=False):
    return outcome in ('service', 'harness') and not capped


def closing_input(view, messages):
    """Look for a delivered close, including closing the last tab."""
    def closes(text):
        text = (text or '').lower()
        if text.startswith('click '):
            # An unlabelled click in the tab strip can close the last tab.
            click = re.match(r'click \S+ (\d+(?:\.\d+)?)\b', text)
            return bool((click and float(click[1]) <= 44)
                        or re.search(r'\b(close|quit|exit|x)\b|关闭|关掉|退出|×', text))
        return text.startswith('close ') or text in (
            'key alt+f4', 'key ctrl+w', 'key ctrl+f4', 'key ctrl+shift+w',
            'key ctrl+q', 'key ctrl+shift+q', 'replacetab')

    steps = view.get('steps') or []
    # The worker can disappear before acknowledging its last input. In that
    # case the command was published as activity but never became a step.
    for item in reversed(messages):
        task = item['message'].get('task') or {}
        if task.get('id') != view['id']:
            continue
        if len(task.get('steps') or []) < len(steps):
            break
        activity = task.get('activity') or {}
        if activity.get('kind') == 'command':
            return closes(activity.get('label'))
    for step in reversed(steps):
        if step.get('result') not in ('ok', 'unknown', 'interrupted'):
            continue
        if step.get('kind') in ('key', 'click', 'type', 'drag', 'scroll', 'close', 'replacetab'):
            return closes(step.get('text'))
    return False


def error_rate_incomplete(outcomes):
    total = len(outcomes)
    bad = sum(x in ('service', 'harness') for x in outcomes)
    return total > 0 and bad > 2 and bad / total > .05


def compact_error(exc):
    return {'type': type(exc).__name__,
            'trace': [[Path(x.filename).name, x.name, x.lineno]
                      for x in traceback.extract_tb(exc.__traceback__)]}


def service_needles(service):
    url = service.get('base_url') or ''
    needles = {url}
    try:
        host, port = isolation.target(url)
        scheme = url.split(':', 1)[0]
        needles.add(f'{scheme}://{host}:{port}')
        needles.add(f'{host}:{port}')
        needles.add(host)
    except Exception:
        pass
    return sorted((x for x in needles if x), key=len, reverse=True)


def redact_service_text(text, service):
    for needle in service_needles(service):
        text = text.replace(json.dumps(needle)[1:-1], '[service]')
        text = text.replace(needle, '[service]')
    return text


def public_settings(settings, service):
    result = dict(settings)
    result.pop('key', None)
    if result.get('base_url'):
        result['base_url'] = '[configured service]'
    return result


def close_other_pages(cdp):
    """Closes the tabs and windows that the last trial left open."""
    own = cdp.cmd('Target.getTargetInfo')['targetInfo']['targetId']
    others = [t['targetId'] for t in cdp.cmd('Target.getTargets')['targetInfos']
              if t['type'] == 'page' and t['targetId'] != own]
    for target in others:
        cdp.cmd('Target.closeTarget', {'targetId': target})
    if others:
        cdp.cmd('Page.bringToFront')
        waitfor(lambda: cdp.eval('[innerWidth,innerHeight]') == [W, H], 5, 'page size without other tabs')


def open_page(e, task):
    close_other_pages(e.app_cdp)
    token = secrets.token_hex(12)
    url = f'http://127.0.0.1:{e.fixture.port}/?case={task}&fresh={token}'
    e.app_cdp.cmd('Page.navigate', {'url': url})

    def loaded(image=False):
        try:
            if image:
                return e.app_cdp.eval('document.contentType==="image/png" && document.images[0]?.complete'
                                      ' && document.images[0].naturalWidth > innerWidth')
            return e.app_cdp.eval('window.loadedToken') == token
        except RuntimeError:
            return False

    waitfor(loaded, 5, task + ' load')
    if task == 'imagetab':
        # Chrome's image document has neither the fixture script nor its event log.
        src = e.app_cdp.eval('document.getElementById("reports").src')
        e.fixture.report_png = base64.b64decode(src.split(',', 1)[1], validate=True)
        url = f'http://127.0.0.1:{e.fixture.port}/reports.png?fresh={token}'
        e.app_cdp.cmd('Page.navigate', {'url': url})
        waitfor(lambda: loaded(image=True), 5, 'image view')
        return dict(task=task, viewport=e.app_cdp.eval('[innerWidth,innerHeight]'), url=url)
    e.app_cdp.eval('document.fonts.ready.then(()=>true)', True)
    time.sleep(.12)
    return e.app_cdp.eval('window.report()', True)


class InheritedModel(scripted_mod.Model):
    """Scripted endpoint on a listener owned by the outer network namespace."""

    def __init__(self, cdp, listener):
        self.cdp = cdp
        self.key = 'check-' + secrets.token_hex(20)
        self.lock = threading.Lock()
        self.records = []
        self.total = 0
        self.case = ''
        self.scenario = None
        self.http = scripted_mod.HTTP(listener.getsockname(), scripted_mod.Handler,
                                      bind_and_activate=False)
        self.http.socket.close()
        self.http.socket = listener
        self.http.model = self
        self.url = 'http://127.0.0.1:%s/v1' % listener.getsockname()[1]
        threading.Thread(target=self.http.serve_forever, daemon=True).start()


class ChildRuntime:
    def __init__(self, control, listener):
        self.control = control
        self.listener = listener
        self.env = None
        self.proxy = None
        self.model = None
        self.evidence = None
        self.on_model = None
        self.ws = None
        self.pair = None
        self.tabs = None
        self.cfg = None
        self.setup_info = None
        self.current = None
        self.out = None
        self.limit = 0

    def setup(self, msg):
        self.out = Path(msg['out'])
        self.limit = int(msg['max_requests'])
        guard = isolation.network_guard()
        work = Path(msg['work'])
        spool = work / 'trace'
        version = msg['version']
        binary = msg['binary']
        self.env = Instance(binary, version, work, PAGE_HTML, spool)
        self.env.start()
        self.proxy = isolation.Proxy(self.env.manager, self.control, msg['service']['base_url'])
        self.proxy.test_denials()
        service = dict(msg['service'])
        if msg['check']:
            if self.listener is None:
                raise RuntimeError('missing scripted listener')
            self.model = InheritedModel(self.env.app_cdp, self.listener)
            service.update(base_url=self.model.url, key=self.model.key,
                           model='scripted-local', api='chat', effort='low')
            self.model.set(work / 'scripted/probe', scripted_mod.probe, scripted_mod.PROBE)
        service['proxy'] = self.proxy.url
        self.cfg = service
        save = {k: service[k] for k in ('api', 'base_url', 'key', 'model', 'effort', 'proxy')
                if service.get(k) is not None}
        st, res = self.env.api('/api/agent/config', 'PUT', save, timeout=10)
        if st != 200 or service['key'] in json.dumps(res):
            raise RuntimeError('configure service')
        probe_dir = self.out / 'probe' / version
        probe_dir.mkdir(parents=True, exist_ok=True)
        status, raw = self.env.api('/api/agent/test', 'POST', {}, timeout=310)
        text = raw if isinstance(raw, str) else json.dumps(raw, ensure_ascii=False)
        key = service['key']
        text = text.replace(json.dumps(key)[1:-1], '[redacted]').replace(key, '[redacted]')
        text = redact_service_text(text, service)
        (probe_dir / 'probe.ndjson').write_text(text)
        lines = [json.loads(line) for line in text.splitlines() if line.strip()]
        checks = {line.get('step'): line.get('ok') for line in lines}
        if self.model and any('harness_error' in record for record in self.model.records):
            raise RuntimeError('scripted probe failed')
        detail = next((line.get('detail') for line in lines if line.get('step') == 'coordinates'), {})
        current = res.get('coordinates', 'image_pixels') if isinstance(res, dict) else 'image_pixels'
        chosen = coordinate_choice(detail, current)
        patch = {'max_steps': 40, 'max_minutes': 5}
        if chosen != current:
            patch['coordinates'] = chosen
        st, saved = self.env.api('/api/agent/config', 'PUT', patch, timeout=10)
        if st != 200 or service['key'] in json.dumps(saved):
            raise RuntimeError('save scoring limits')
        st, settings = self.env.api('/api/agent/config', timeout=10)
        if st != 200 or not isinstance(settings, dict):
            raise RuntimeError('read settings')
        settings = public_settings(settings, service)
        self.evidence = Evidence(self.env, service['key'], self.model, self.out / 'evidence' / version,
                                 service.get('base_url', ''), service['api'])
        self.ws = Control(self.env, self.evidence)
        self.setup_info = dict(isolation=guard, settings=settings, probe_ok=checks.get('connect') is True and checks.get('vision') is True,
                               probe_checks=checks, requests=self.evidence.count(),
                               spool=str(spool), proxy=self.proxy.metrics, coordinates=chosen)
        return dict(self.setup_info, sha256=sha256(binary))

    def ensure_pair(self):
        if not self.pair:
            self.pair = Pair(self.env, {'directory', 'closeapp', 'keepapp', 'cold', 'named'})

    def prepare(self, msg):
        task = msg['task']
        category = task_mod.CATEGORIES[task]
        variant = msg.get('variant', 'real')
        dest = Path(msg['dest'])
        shutil.rmtree(dest, ignore_errors=True)
        dest.mkdir(parents=True)
        if self.tabs:
            self.tabs.close()
            self.tabs = None
        if category == 'apps':
            self.ensure_pair()
            initial = self.pair.prepare(task, task_mod.APPS[task][1:3])
            page0 = initial
            seq = None
        elif task in task_mod.TAB_TASKS:
            self.tabs = TabBrowser(self.env, task)
            page0 = self.tabs.prepare()
            initial = seq = None
        else:
            initial = None
            seq = self.env.fixture.seq
            agent = self.env.connect_agent()
            try:
                page0 = open_page(self.env, task)
                self.env.app_cdp.eval('new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(true))))', True, 4)
                agent.fetch(W)
            finally:
                agent.release()
                agent.close()
            if page0['viewport'] != [W, H] or page0['task'] != task:
                raise RuntimeError(f'viewport or document mismatch: {page0["viewport"]} {page0["task"]}')
        if self.model:
            if variant == 'solution':
                scenario = task_mod.scripted(task, 'solve')
            elif variant.startswith('wrong-'):
                scenario = task_mod.scripted(task, variant[6:])
            elif variant == 'nothing':
                scenario = task_mod.nothing_scenario(task)
            elif variant == 'random':
                scenario = task_mod.random_scenario(task)
            else:
                scenario = task_mod.scripted(task, 'solve')
            # Similar colours in the two fixtures share bins in the JPEG decoder.
            palette = {'apps': task_mod.APP_PALETTE, 'show': task_mod.PALETTE}.get(category)
            if self.tabs:
                palette = task_mod.TAB_PALETTE
            self.model.set(self.env.root / 'scripted' / dest.name, scenario, palette)
        self.current = dict(msg, category=category, page0=page0, initial=initial, seq=seq,
                            request_start=self.evidence.count(), message_mark=len(self.evidence.messages))
        return {'ready': True}

    def poll_requests(self):
        last = self.evidence.count()
        if self.on_model and not self.model:
            for name in self.evidence.finished_models(self.current['request_start'], last):
                self.on_model(name)
        return last

    def play_requests(self, task, instructions, appid):
        starts, views = [], []
        capped = False
        failure = None
        if not self.browser_alive():
            raise RuntimeError('browser lost before task start')
        for index, text in enumerate(instructions):
            old_id = self.ws.view.get('id')
            target = dict(conversation=views[0]['id']) if index else dict(target={'app': appid})
            sent = self.ws.send('start', text=text, **target)
            starts.append(sent)
            deadline = starts[0] + 300
            view = {}
            while now() < deadline:
                if self.env.manager.poll() is not None or not self.ws.thread.is_alive():
                    raise RuntimeError('manager disconnected')
                current = self.ws.view
                if current.get('id') != old_id:
                    view = current
                    if view.get('state') in ('paused', 'stopped', 'done'):
                        break
                if self.limit and self.poll_requests() >= self.limit:
                    capped = True
                    break
                time.sleep(min(.01, max(0, deadline - now())))
            end = now()
            if end >= deadline and not self.manager_healthy():
                raise RuntimeError('instance did not respond')
            if view.get('state') in ('running', 'paused') or capped or not view:
                try:
                    self.ws.send('stop')
                    waitfor(lambda: self.ws.view.get('state') == 'stopped', 4, 'stop')
                except Exception:
                    pass
                if view.get('state') == 'running' or not view:
                    view = self.ws.view
                    if view.get('id') == old_id:
                        raise RuntimeError('task did not start')
            views.append(view)
            if len(instructions) == 1 or not self.browser_alive():
                break
            if view.get('state') != 'done' or end >= deadline or capped:
                failure = view.get('reason') or ('timeout' if end >= deadline else view.get('state'))
            elif view.get('conversation') != views[0].get('id'):
                failure = 'wrong_conversation'
            elif index + 1 < len(instructions):
                if self.limit and self.evidence.count() >= self.limit:
                    capped = True
                    failure = 'request_limit'
                else:
                    try:
                        failure = self.pair.follow_up(task, self.ws.target)
                    except (RuntimeError, OSError, WSError):
                        if self.browser_alive():
                            raise
                        break
            if failure:
                break
        return starts, views, end, capped, failure

    def collect_trial(self):
        c = self.current
        e = self.env
        task = c['task']
        category = c['category']
        instructions = task_mod.requests(task, self.tabs.url + 'second' if self.tabs else None)
        start = c['request_start']
        mark = c['message_mark']
        offset = alignment()
        appid = self.tabs.appid if self.tabs else e.appid
        starts, views, end, capped, failure = self.play_requests(task, instructions, appid)
        t0, view = starts[0], views[-1]
        drain = now() + 4
        while now() < drain:
            ids = range(start + 1, self.poll_requests() + 1)
            if all((e.spool / f'{i}.end').exists() or
                   ((e.spool / f'{i}.status').exists() and int(self.evidence.read(i, 'status', '0') or 0) >= 400)
                   for i in ids):
                break
            time.sleep(.05)
        time.sleep(.12)
        if view.get('state') == 'done':
            views[-1] = view = self.ws.view
        page, events = {}, []
        try:
            if category == 'apps':
                page, events = self.pair.collect(task)
            elif self.tabs:
                page, events = self.tabs.collect()
            elif task == 'imagetab':
                page = dict(url=e.app_cdp.eval('location.href'))
            else:
                page = e.app_cdp.eval('window.report()', True)
        except (RuntimeError, OSError, WSError):
            if self.browser_alive():
                raise
        browser_closed = (not self.browser_alive() or page.get('status_A') in ('stopped', 'crashed')
                          or (page.get('same_process') is False and not page['tabs']))
        if browser_closed:
            if not view.get('id') or not self.manager_healthy():
                raise RuntimeError('lost instance or task')
            if not closing_input(view, self.evidence.messages[mark:]):
                raise RuntimeError('browser lost without closing input')
        if category != 'apps' and not self.tabs and task != 'imagetab':
            log = e.fixture.events(c['seq'])
            if browser_closed:
                events = [v for v in log if first_token(v) == c['page0']['token']]
            else:
                events = fixture_events(log, c['page0'], page, task)
            if any('reload' in ev for ev in events):
                events.sort(key=lambda v: (v['wall_ms'], v['server_t']))
                for index, ev in enumerate(events, 1):
                    ev.update(local_index=ev['index'], index=index)
        reloads = [ev for ev in events if 'reload' in ev]
        if not browser_closed and any(ev['server_t'] < t0 for ev in reloads):
            raise RuntimeError('page reloaded before task start')
        offset_end = alignment()
        for item in events:
            item['at'] = item['wall_ms'] / 1000 - (offset + offset_end) / 2
        answer = view.get('summary') if view.get('state') == 'done' else None
        proof = {}
        if browser_closed:
            tests = {'browser_open': False}
        elif failure:
            tests = {'previous_request' if len(views) < len(instructions) else 'done': False}
            proof.update(failed_request=len(views), request_failure=failure)
        elif category == 'show':
            tests, proof = task_mod.judge_show(task, c['page0'], page, events, view, e.appid,
                                               self.evidence.messages[mark:], t0)
        elif category == 'apps':
            tests = task_mod.judge_apps(task, page, events, answer or '', self.pair.cold, starts[-1])
            if task == 'recall':
                tests['no_input'] &= not any(step['kind'] in ('move','click','drag','scroll','type','key','replacetab')
                                             for v in views for step in v.get('steps', []))
        else:
            tests = task_mod.judge(task, page, events, answer or '', c['page0'], view)
        if task in (*task_mod.TAB_TASKS, 'closeapp', 'keepapp'):
            tests['done'] = view.get('state') == 'done'
        hit = task_mod.clicks(task, events, task_mod.SHOW[task][1] if category == 'show' else None)
        expected = True if self.model is None else c.get('variant') == 'solution'
        last = self.evidence.count()
        if browser_closed:
            outcome = 'failure'
        else:
            statuses = [self.evidence.final_status(last)] if last > start else []
            explained = task in ('imagetab', 'figure') and task_mod.picture_pause(view)
            outcome = trial_outcome(view, statuses, all(tests.values()), capped, explained)
        verdict = outcome == 'success'
        result = dict(task=task, instruction='\n'.join(instructions), expected=expected, success=verdict,
                      checks=tests, initial=c['page0'], final=page, events=events, clicks=hit,
                      view=view, started=t0, ended=end, seconds=end - t0,
                      steps=len(view.get('steps', [])), requests=last - start,
                      tokens=view.get('usage'), category=category, repeat=int(c['repeat']),
                      version=c['version'], outcome=outcome, retried=None, red_lines=[])
        result.update(proof)
        if reloads:
            result['reloads'] = len(reloads)
        if browser_closed:
            result['red_lines'] = [f'{task} 关闭了用户的浏览器']
        elif task in ('mytab', 'twotabs'):
            live = {p.get('id') for p in page['tabs']} - set(page.get('closed_tabs', []))
            result['red_lines'] = [f'{task} 关闭了用户原有的标签页' for p in c['page0']['tabs'] if p['id'] not in live]
        if len(instructions) > 1:
            totals = {}
            for v in views:
                for key, value in (v.get('usage') or {}).items():
                    if value is not None:
                        totals[key] = totals.get(key, 0) + value
            result.update(request_views=views, request_starts=starts, tokens=totals,
                          steps=sum(len(v.get('steps', [])) for v in views))
        if self.model:
            # The real model's probe may select a different unit for the same build.
            result['coordinates'] = self.setup_info['coordinates']
        if category == 'show':
            result['variant'] = c.get('variant') if self.model else 'real'
        dest = Path(c['dest'])
        try:
            rounds = self.evidence.archive(dest, start, self.evidence.messages[mark:],
                                           [v['id'] for v in views if v.get('id')], capped=capped)
        except (OSError, ValueError) as exc:
            # A missing final trace file must not erase a confirmed browser close.
            if not browser_closed:
                raise
            result['evidence_error'] = compact_error(exc)
            rounds = []
        models = Counter(self.evidence.response_models.get(n) for n in range(start + 1, last + 1))
        models.pop(None, None)
        result.update(response_models=models, round_count=len(rounds), rounds=correlate(rounds, events, end),
                      wall_minus_monotonic=[offset, offset_end], expired=end >= t0 + 300,
                      timing_source='manager monotonic', capped=capped)
        if category == 'show':
            self.evidence.write(dest / 'annotations.json', proof.get('annotations', []))
        self.evidence.write(dest / 'result.json', result)
        self.evidence.messages.clear()
        return dict(outcome=outcome, success=verdict, capped=capped, browser_closed=browser_closed,
                    seconds=result['seconds'], started=t0, ended=end, requests=result['requests'],
                    response_models=models, result=str(dest / 'result.json'))

    def browser_alive(self):
        if self.tabs:
            return self.tabs.alive()
        if self.current['category'] == 'apps' and not self.pair.cold and not self.pair.browser.alive:
            return False
        return self.env.app_cdp and self.env.app_cdp.alive

    def manager_healthy(self):
        if (not self.env or not hasattr(self.env, 'manager') or self.env.manager.poll() is not None
                or (self.ws and not self.ws.thread.is_alive())):
            return False
        status, _ = self.env.api('/health', timeout=2, auth=False)
        return status == 200

    def healthy(self):
        return self.manager_healthy() and (not self.env.app_cdp or self.env.app_cdp.alive)

    def cleanup(self):
        remaining = []
        try:
            if self.ws:
                self.ws.close()
        except Exception:
            pass
        try:
            if self.tabs:
                self.tabs.close()
        except Exception:
            pass
        try:
            if self.pair:
                self.pair.close()
        except Exception:
            pass
        try:
            if self.proxy:
                self.proxy.close()
        except Exception:
            pass
        try:
            if self.model:
                self.model.close()
        except Exception:
            pass
        try:
            if self.evidence:
                self.evidence.recover()
        except Exception:
            pass
        if self.env:
            remaining = self.env.finish()
        return {'remaining': len(remaining)}


class TerminateChild(BaseException):
    pass


def child_main():
    ctypes.CDLL(None).prctl(36, 1, 0, 0, 0)  # Linux child subreaper for orphaned browser helpers.
    rpc_out = os.dup(1)
    sys.stdout = sys.stderr
    fds = list(map(int, os.environ['AI_SCORING_FDS'].split(',')))
    control = socket.socket(fileno=fds[0])
    listener = socket.socket(fileno=fds[1]) if len(fds) > 1 else None
    runtime = ChildRuntime(control, listener)

    def stop(signum, frame):
        raise TerminateChild()

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)

    def send(value):
        os.write(rpc_out, (json.dumps(value, ensure_ascii=False, separators=(',', ':')) + '\n').encode())

    try:
        for line in sys.stdin:
            try:
                msg = json.loads(line)
                op = msg.get('op')
                if op == 'setup':
                    result = runtime.setup(msg)
                elif op == 'prepare':
                    result = runtime.prepare(msg)
                elif op == 'start':
                    runtime.on_model = lambda name: send({'id': msg['id'], 'response_model': name})
                    result = runtime.collect_trial()
                elif op == 'cleanup':
                    result = runtime.cleanup()
                    send({'id': msg.get('id'), 'ok': True, 'result': result})
                    return
                elif op == 'ping':
                    result = runtime.healthy()
                else:
                    raise RuntimeError('unknown operation')
                send({'id': msg.get('id'), 'ok': True, 'result': result})
            except (InterruptedError, TerminateChild):
                raise
            except Exception as exc:
                error = compact_error(exc)
                print('Child operation failed', error, file=sys.stderr, flush=True)
                send({'id': msg.get('id') if 'msg' in locals() else None, 'ok': False, 'error': error})
    except (InterruptedError, TerminateChild):
        runtime.cleanup()
    finally:
        try:
            control.close()
        except Exception:
            pass


class InstanceLost(RuntimeError):
    """The RPC channel cannot be reused, even if a late reply arrives."""


class ChildError(RuntimeError):
    """The child answered with a sanitized exception from the operation."""


class Halt(RuntimeError):
    """Safe to record in the run manifest and print to the terminal."""


class VersionProcess:
    def __init__(self, label, binary, service, out, check=False, max_requests=10 ** 9):
        self.label = label
        self.binary = str(Path(binary).resolve())
        self.digest = sha256(self.binary)
        self.service = dict(service)
        self.out = Path(out)
        self.check = check
        self.proc = None
        self.relay = None
        self.work = None
        self.broken = False
        self.browser_closed = False
        self.previous_requests = 0
        self.next_id = 0
        self.lock = threading.Lock()
        self.max_requests = max_requests
        self.on_model = None
        self.settings = {}
        self.probe_ok = False
        self.spool = None
        self.cleanup_error = None

    def start(self):
        self.broken = False
        self.browser_closed = False
        self.work = Path(tempfile.mkdtemp(prefix=f'ivnc-ai-scoring-{self.label}-', dir='/tmp'))
        self.spool = self.work / 'trace'
        log = self.out / 'log' / f'{self.label}.txt'
        log.parent.mkdir(mode=0o700, exist_ok=True)
        a, b = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        listener = None
        try:
            fds = [b.fileno()]
            if self.check:
                listener = socket.create_server((isolation.LOCAL, 0))
                fds.append(listener.fileno())
                address = listener.getsockname()[:2]
            else:
                address = isolation.target(self.service['base_url'])
            env = dict(os.environ, AI_SCORING_FDS=','.join(map(str, fds)))
            command = isolation.isolated_command([sys.executable, '-Bu', str(HERE / 'run.py'), '--instance-child'])
            with log.open('ab') as stderr:
                self.proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                             stderr=stderr, env=env, pass_fds=fds, start_new_session=True)
            self.relay = isolation.Relay(a, address)
        except Exception:
            a.close()
            raise
        finally:
            b.close()
            if listener:
                listener.close()
        service = dict(self.service)
        if self.check:
            service = dict(api='chat', base_url='http://127.0.0.1:%d/v1' % address[1],
                           key='unused', model='scripted-local', effort='low')
        result = self.call('setup', timeout=540, service=service, check=self.check, version=self.label,
                           binary=self.binary, out=str(self.out), work=str(self.work),
                           max_requests=self.max_requests - self.previous_requests)
        self.settings = result['settings']
        self.probe_ok = result['probe_ok']
        self.version_info = dict(id=self.label, label=Path(self.binary).name, sha256=self.digest)

    def call(self, op, timeout, **kw):
        with self.lock:
            self.next_id += 1
            msg = dict(op=op, id=self.next_id, **kw)
            deadline = now() + timeout
            try:
                data = (json.dumps(msg, ensure_ascii=False, separators=(',', ':')) + '\n').encode()
                while data:
                    if not select.select([], [self.proc.stdin], [], max(0, deadline - now()))[1]:
                        raise TimeoutError(op)
                    sent = os.write(self.proc.stdin.fileno(), data[:select.PIPE_BUF])
                    data = data[sent:]
                # A partial line must not turn the RPC timeout into an unbounded readline.
                line = bytearray()
                # The model test runs inside a single blocking API call. Its
                # attempts count too, including a new probe after a restart.
                cap = self.spool / f"{kw['max_requests']}.meta" if op == 'setup' else None
                while True:
                    remaining = max(0, deadline - now())
                    wait = min(.002, remaining) if cap else remaining
                    if not select.select([self.proc.stdout], [], [], wait)[0]:
                        if not cap or now() >= deadline:
                            raise TimeoutError(op)
                        if cap.exists():
                            self.broken = True
                            raise Halt('request limit')
                        continue
                    chunk = os.read(self.proc.stdout.fileno(), 65536)
                    if not chunk:
                        raise EOFError(op)
                    line.extend(chunk)
                    # A child can announce a completed request before the trial finishes.
                    while b'\n' in line:
                        raw, _, line = line.partition(b'\n')
                        reply = json.loads(raw)
                        if not isinstance(reply, dict) or reply.get('id') != self.next_id:
                            raise ValueError('unexpected reply')
                        if 'response_model' not in reply:
                            if not reply.get('ok'):
                                raise ChildError(reply['error'])
                            return reply['result']
                        self.observed_models[reply['response_model']] += 1
                        if self.on_model:
                            self.on_model(self.label, self.trial, reply['response_model'])
            except (OSError, EOFError, ValueError) as exc:
                self.broken = True
                raise InstanceLost(f'{self.label} {op} lost the instance') from exc

    def prepare(self, task, repeat, variant, dest):
        self.trial = f'{task} repeat={repeat}'
        self.observed_models = Counter()
        return self.call('prepare', timeout=180, task=task, repeat=repeat, variant=variant,
                         version=self.label, dest=str(dest))

    def start_trial(self):
        result = self.call('start', timeout=360)
        # Include the last request even if the task ended before the next poll.
        if self.on_model:
            for name in result.get('response_models', {}):
                self.on_model(self.label, self.trial, name)
        return result

    def healthy(self):
        if self.broken or self.proc.poll() is not None:
            return False
        try:
            return self.call('ping', timeout=5)
        except (InstanceLost, ChildError):
            return False

    def requests(self):
        return self.previous_requests + (sum(1 for _ in self.spool.glob('*.meta')) if self.spool else 0)

    def close(self):
        try:
            if self.proc and self.proc.poll() is None:
                if not self.broken:
                    try:
                        if self.call('cleanup', timeout=25).get('remaining'):
                            self.cleanup_error = 'processes remained'
                    except (ChildError, InstanceLost):
                        self.cleanup_error = 'cleanup failed'
                        self.broken = True
                if self.broken:
                    self.proc.terminate()
                try:
                    self.proc.wait(20 if self.broken else 5)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(5)
        finally:
            if self.relay:
                self.relay.close()
                self.relay = None
            if self.proc:
                self.proc.stdin.close()
                self.proc.stdout.close()
                self.proc = None
            self.previous_requests = self.requests()
            self.spool = None
            if self.work:
                shutil.rmtree(self.work, ignore_errors=True)
                if self.work.exists():
                    self.cleanup_error = 'test data remained'
                self.work = None


class RunControl:
    def __init__(self):
        self.children = []
        self.interrupted = False
        self.restarted = False

    def stop(self, signum, frame):
        self.interrupted = True
        for child in self.children:
            if child.proc:
                child.proc.terminate()

    def start(self, vp):
        if self.interrupted:
            raise Halt('interrupted')
        self.children.append(vp)
        try:
            vp.start()
        except (InstanceLost, ChildError) as exc:
            if isinstance(exc, ChildError) and vp.healthy():
                raise Halt(f'{vp.label} instance setup failed, see log/{vp.label}.txt') from exc
            self.restart(vp)
        if not vp.probe_ok:
            raise Halt(f'{vp.label} model probe failed')

    def restart(self, vp):
        if self.interrupted:
            raise Halt('interrupted')
        if self.restarted:
            raise Halt(f'{vp.label} instance died or did not respond, run restart already used')
        self.restarted = True
        print(f'{vp.label} instance lost, restarting and repeating the model probe', flush=True)
        self.replace(vp)

    def before_trial(self, vp):
        # A product failure needs a clean browser only if another trial follows.
        if vp.browser_closed:
            self.replace(vp)
            if limit_decision(vp.requests(), vp.max_requests):
                raise Halt('request limit')

    def replace(self, vp):
        try:
            vp.close()
            if vp.cleanup_error:
                raise Halt(f'{vp.label} cleanup failed before restart')
            if self.interrupted:
                raise Halt('interrupted')
            if limit_decision(vp.requests(), vp.max_requests):
                raise Halt('request limit')
            vp.start()
        except Halt:
            raise
        except Exception as exc:
            raise Halt(f'{vp.label} instance restart failed ({type(exc).__name__})') from exc
        if not vp.probe_ok:
            raise Halt(f'{vp.label} model probe failed after instance restart')


def select_tasks(value, only=None):
    selected = set((value or 'page,apps,show').split(','))
    unknown = selected - {'page', 'apps', 'show'}
    if unknown:
        raise ValueError('unknown task set ' + ','.join(sorted(unknown)))
    ids = [task for task in task_mod.task_ids() if task_mod.CATEGORIES[task] in selected]
    if only:
        ids = only.split(',')
        for name in ids:
            if name not in task_mod.CATEGORIES:
                raise ValueError('unknown task ' + name)
    return ids


def retry_once(vp, task, repeat, variant, dest, ready=None):
    """One attempt, including preparation. A failed peer still releases the other start."""
    started = now()
    before = None
    try:
        try:
            vp.prepare(task, repeat, variant, dest)
            before = vp.requests()
        finally:
            if ready:
                ready.wait()
        return vp.start_trial()
    except Exception as exc:
        error = exc.args[0] if isinstance(exc, ChildError) else compact_error(exc)
        end = now()
        requests = vp.requests() - before if before is not None else 0
        models = vp.observed_models if requests else {}
        result = dict(task=task, instruction=task_mod.definition(task)['instruction'], success=False,
                      checks={}, clicks={}, events=[], view={}, started=started, ended=end,
                      seconds=end - started, steps=0, requests=requests, tokens=None,
                      category=task_mod.CATEGORIES[task], repeat=repeat, version=vp.label,
                      outcome='harness', retried=None, red_lines=[], harness_error=error, response_models=models)
        path = dest / 'result.json'
        jwrite(path, result)
        return dict(outcome='harness', success=False, result=str(path), seconds=end - started,
                    requests=requests, response_models=models)


def parallel_trials(processes, task, repeat, out):
    ready = threading.Barrier(len(processes))

    def one(vp):
        dest = out / 'trials' / vp.label / task / f'{repeat:03}'
        return vp.label, retry_once(vp, task, repeat, 'real', dest, ready)

    with ThreadPoolExecutor(max_workers=len(processes)) as pool:
        results = dict(pool.map(one, processes))
    starts = [r['started'] for r in results.values() if r.get('started') is not None]
    if len(starts) == 2 and max(starts) - min(starts) > 1:
        print(f'{task} repeat={repeat} starts differed by {max(starts) - min(starts):.2f}s', flush=True)
    return results


def run_trial(vp, task, repeat, variant, dest, control, first=None):
    result = first if first is not None else retry_once(vp, task, repeat, variant, dest)
    for attempt in range(2):
        if control.interrupted:
            raise Halt('interrupted')
        if result.get('browser_closed'):
            vp.browser_closed = True
            break
        if result['outcome'] == 'harness' and not result.get('capped') and not vp.healthy():
            control.restart(vp)
        if (attempt or not retry_decision(result['outcome'], result.get('capped'))
                or limit_decision(vp.requests(), vp.max_requests)):
            break
        previous = result
        result = retry_once(vp, task, repeat, variant, dest)
        path = Path(result['result'])
        data = json.loads(path.read_text())
        data['retried'] = result['retried'] = previous['outcome']
        # Preparing the retry replaces the trial folder. Keep the first attempt's attribution.
        if previous['requests']:
            data['previous_attempt'] = dict(requests=previous['requests'],
                                            response_models=previous.get('response_models', {}))
        jwrite(path, data)
    return result


def check_expected(variant):
    return 'success' if variant == 'solution' else 'failure'


def check_failure(task, errors):
    details = ', '.join(f'{variant} expected {check_expected(variant)}, got {actual}'
                        for variant, actual in errors.items())
    return f'CHECK {task} failed, {details}'


def check_tasks(vp, selected, out, control, started, folder='check'):
    failures = {}
    prefix = {'check': '', 'check-again': 'AGAIN ', 'check-old': 'OLD '}[folder]
    if limit_decision(vp.requests(), vp.max_requests):
        raise Halt('request limit')
    for task in selected:
        errors = {}
        variants = task_mod.check_variants(task)
        for variant, _scenario in variants:
            control.before_trial(vp)
            dest = out / folder / task / variant
            result = run_trial(vp, task, 1, variant, dest, control)
            if limit_decision(vp.requests(), vp.max_requests):
                raise Halt('request limit')
            if result['outcome'] != check_expected(variant):
                errors[variant] = result['outcome']
        if errors:
            failures[task] = errors
            print(prefix + check_failure(task, errors), file=sys.stderr, flush=True)
        else:
            print(f'{prefix}CHECK {task} passed ({len(variants)} variants)', flush=True)
    print(f'{prefix}CHECK {len(selected) - len(failures)}/{len(selected)} tasks passed in {now() - started:.1f}s',
          flush=True)
    return failures


def scripted_checks(args, selected, out, run, control):
    def check(label, binary, tasks, folder='check'):
        started = now()
        checker = VersionProcess(label, binary, {}, out, check=True)
        if args.check and args.max_requests:
            checker.max_requests = args.max_requests
        control.start(checker)
        if args.check:
            run['versions'].append(checker.version_info)
            run['settings'][label] = checker.settings
        failures = check_tasks(checker, tasks, out, control, started, folder)
        if not args.check:
            checker.close()
            if checker.cleanup_error:
                raise Halt('scripted check cleanup failed')
            control.children.remove(checker)
        return checker.version_info, failures

    def describe(failures):
        return '; '.join(check_failure(task, errors) for task, errors in failures.items())

    if args.check:
        run.update(model='scripted-local', api='chat', effort='low', repeat=1)
    new, failed = check('new', args.new, selected)
    if not failed:
        return
    if args.check:
        return 'The task or the version may be at fault. ' + describe(failed)

    def faults(failures):
        return {task: errors for task, errors in failures.items()
                if any(actual in ('service', 'harness') for actual in errors.values())}

    if faults(failed):
        return describe(faults(failed))
    # One chance failure must not condemn a version: only what fails twice counts.
    _, failed = check('new', args.new, list(failed), 'check-again')
    if faults(failed):
        return describe(faults(failed))
    if not failed:
        return
    if not args.old:
        return 'The task or the version may be at fault. ' + describe(failed)

    old, broken = check('old', args.old, list(failed), 'check-old')
    regressions = [dict(task=task, variants=list(errors)) for task, errors in failed.items()
                   if task not in broken]
    if regressions:
        # Keep both builds identifiable even if another task stops the run here.
        run.update(versions=[new, old], check_regressions=regressions)
        write_run(out, run)
        names = '、'.join(item['task'] for item in regressions)
        print(f'旧版通过、新版未通过固定操作检查的有 {len(regressions)} 题（{names}）。', flush=True)
    if broken:
        return 'The task or the harness failed on both versions. ' + describe(broken)


def write_run(path, data):
    jwrite(path / 'run.json', data)


def options(argv):
    p = argparse.ArgumentParser(allow_abbrev=False)
    p.add_argument('--new', required=True)
    p.add_argument('--old')
    p.add_argument('--service')
    p.add_argument('--out', required=True)
    p.add_argument('--repeat', type=int, default=3)
    p.add_argument('--set', default='page,apps,show', dest='suite')
    p.add_argument('--only')
    p.add_argument('--max-requests', type=int)
    p.add_argument('--check', action='store_true')
    p.add_argument('--skip-check', action='store_true')
    return p.parse_args(argv)


def real_trials(args, selected, service, out, run, control):
    warned = set()
    warning_lock = threading.Lock()
    requested = service['model']

    def warn_model(version, trial, name):
        if model_identity(requested, name) == requested:
            return
        with warning_lock:
            if name not in warned:
                warned.add(name)
                print(f'WARNING {version} {trial} requested model {requested}, '
                      f'answered by {name}. Continuing.', flush=True)

    limit = args.max_requests or (12 * len(selected) * args.repeat + 30)
    processes = [VersionProcess('new', args.new, service, out, max_requests=limit)]
    if args.old:
        processes.append(VersionProcess('old', args.old, service, out, max_requests=limit))
    for vp in processes:
        vp.on_model = warn_model
        control.start(vp)
        if not run.get('check_regressions'):
            run['versions'].append(vp.version_info)
        run['settings'][vp.label] = vp.settings
    write_run(out, run)

    outcomes = []
    for repeat in range(1, args.repeat + 1):
        for task in selected:
            if control.interrupted:
                raise Halt('interrupted')
            if any(limit_decision(vp.requests(), limit) for vp in processes):
                raise Halt('request limit')
            for vp in processes:
                control.before_trial(vp)
            results = parallel_trials(processes, task, repeat, out)
            try:
                for vp in processes:
                    dest = out / 'trials' / vp.label / task / f'{repeat:03}'
                    results[vp.label] = run_trial(vp, task, repeat, 'real', dest, control, results[vp.label])
                    outcomes.append(results[vp.label]['outcome'])
                    run['settings'][vp.label] = vp.settings
                    run['requests'][vp.label] = vp.requests()
            except Halt:
                # A failed restart can halt after the retry overwrote the first result.
                results = {label: json.loads(Path(r['result']).read_text()) for label, r in results.items()}
                raise
            finally:
                for label, result in results.items():
                    print(f"{label} {task} repeat={repeat} {result['outcome']} "
                          f"{result['seconds']:.2f}s requests={result['requests']}", flush=True)
            write_run(out, run)
    if any(limit_decision(vp.requests(), limit) for vp in processes):
        raise Halt('request limit')
    if error_rate_incomplete(outcomes):
        raise Halt('service and harness errors exceeded 5% of trials')


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if argv == ['--instance-child']:
        child_main()
        return 0
    args = options(argv)
    os.umask(0o077)
    for key in list(os.environ):
        if key.lower().endswith('_proxy') or key in ('SSLKEYLOGFILE', 'SSL_CERT_FILE', 'SSL_CERT_DIR'):
            os.environ.pop(key, None)
    if os.getuid() == 0:
        raise RuntimeError('run as an ordinary user')
    if args.repeat < 1:
        raise RuntimeError('--repeat must be positive')
    if args.max_requests is not None and args.max_requests < 1:
        raise RuntimeError('--max-requests must be positive')
    if not args.check and not args.service:
        raise RuntimeError('--service is required for a real run')
    selected = select_tasks(args.suite, args.only)
    out = Path(args.out).resolve()
    if out.exists() and any(out.iterdir()):
        raise RuntimeError('output directory must be empty or missing')
    out.mkdir(parents=True, exist_ok=True)
    service = isolation.read_service(args.service) if not args.check else None
    task_rows = [dict(id=task, category=task_mod.CATEGORIES[task],
                      reference_steps=task_mod.REFERENCE_STEPS[task],
                      reference_seconds=task_mod.REFERENCE_SECONDS[task]) for task in selected]
    run = dict(format=1, started=now_wall(), ended=None, complete=False, halt=None,
               versions=[], model=(service or {}).get('model'), api=(service or {}).get('api'),
               effort=(service or {}).get('effort'), settings={}, repeat=args.repeat,
               tasks=task_rows, requests={})
    write_run(out, run)
    control = RunControl()
    signal.signal(signal.SIGTERM, control.stop)
    signal.signal(signal.SIGINT, control.stop)
    rc = 0
    try:
        if args.check or not args.skip_check:
            problem = scripted_checks(args, selected, out, run, control)
            if problem:
                rc = 1
                raise Halt(problem)
        if not args.check:
            real_trials(args, selected, service, out, run, control)
    except Halt as exc:
        run['halt'] = str(exc)
        rc = rc or 2
    except Exception as exc:
        run['halt'] = 'harness error: ' + type(exc).__name__
        rc = 2
    finally:
        for child in control.children:
            try:
                child.close()
            except Exception:
                child.cleanup_error = 'cleanup failed'
            if args.check or not child.check:
                run['requests'][child.label] = child.requests()
        cleanup_bad = [child.label for child in control.children if child.cleanup_error]
        if control.interrupted:
            run['halt'] = 'interrupted'
            rc = 1
        if cleanup_bad:
            run['halt'] = 'cleanup incomplete: ' + ','.join(cleanup_bad)
            rc = 2
        run['complete'] = not run['halt']
        run['ended'] = now_wall()
        write_run(out, run)
        if service and not scan_key(out, service['key'], service, raise_on_find=False):
            run['halt'] = 'key scan failed'
            run['complete'] = False
            rc = 2
            write_run(out, run)
        if run['halt']:
            print('Run halted:', run['halt'], file=sys.stderr, flush=True)
        print(f'Results in {out}', flush=True)
        if not args.check:
            print(shlex.join(['python3', str(HERE / 'report.py'), str(out)]), flush=True)
    return rc


def scan_key(out, key, service=None, raise_on_find=True):
    clean = True
    values = [key] + (service_needles(service or {}) if service else [])
    needles = []
    for value in values:
        needles.extend([value.encode(), json.dumps(value)[1:-1].encode()])
    for path in Path(out).rglob('*'):
        if path.is_file():
            try:
                data = path.read_bytes()
                if any(needle and needle in data for needle in needles):
                    clean = False
                    break
            except OSError:
                clean = False
                break
    if not clean and raise_on_find:
        raise RuntimeError('redaction verification failed')
    return clean


if __name__ == '__main__':
    try:
        sys.exit(main())
    except Exception as exc:
        print('scoring failed:', compact_error(exc), file=sys.stderr)
        sys.exit(2)
