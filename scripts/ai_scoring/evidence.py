"""Export request and reply evidence from the product trace. Times are monotonic seconds."""
import base64
import hashlib
import json
from urllib.parse import urlsplit

from instance import jwrite

FIELDS = ('picture_ready', 'request_sent', 'response_headers', 'first_text',
          'first_command_complete', 'first_command_result')


def response_model(wire, api):
    """Read the last reported name from the traced SSE body, even if it ended early."""
    name = None
    # Match the engine's SSE framing: join data fields, ignore event names and comments.
    for event in wire.replace(b'\r\n', b'\n').split(b'\n\n'):
        data = b'\n'.join(line[5:] for line in event.splitlines() if line.startswith(b'data:'))
        if not data or data.strip() == b'[DONE]':
            continue
        try:
            obj = json.loads(data)
        except (ValueError, RecursionError):
            continue
        if not isinstance(obj, dict):
            continue
        if api == 'responses':
            obj = obj.get('response')
        value = obj.get('model') if isinstance(obj, dict) else None
        if isinstance(value, str) and value.strip() and value.isprintable():
            name = value.strip()
    return name


def pictures(obj, dest, label):
    saved = []
    for message in obj.get('messages', obj.get('input', [])):
        parts = message.get('content')
        if not isinstance(parts, list):
            continue
        for part in parts:
            if 'image_url' not in part:
                continue
            src = part['image_url']
            url = src if isinstance(src, str) else src['url']
            prefix, encoded = url.split(',', 1)
            data = base64.b64decode(encoded, validate=True)
            name = f'{label}-{len(saved)}.jpg'
            (dest / name).write_bytes(data)
            part['image_url'] = name
            saved.append(dict(file=name, encoding=prefix, sha256=hashlib.sha256(data).hexdigest()))
    return saved


def blank_picture(body):
    messages = body.get('messages', body.get('input', []))
    parts = messages[-1]['content']
    return parts[0].get('text', '').rsplit('\n', 1)[-1].startswith('The picture is blank.')


def correlate(rounds, events, end):
    for i, row in enumerate(rounds):
        start = row['first_command_complete']
        stop = rounds[i + 1]['picture_ready'] if i + 1 < len(rounds) else end
        after = [ev for ev in events if start and stop and start <= ev['at'] < stop]
        first = next(iter(after), None)
        row['first_event_at_page'] = first['at'] if first else None
        row['first_event'] = first['type'] if first else None
        row['first_event_index'] = first['index'] if first else None
        row['first_input_at_page'] = next((ev['at'] for ev in after if ev.get('trusted')), None)
    return rounds


class Evidence:
    def __init__(self, env, key, model, folder, service_url='', api=None):
        self.e, self.model, self.folder = env, model, folder
        self.api = api
        self.response_models = {}
        self.secrets = [key, env.password, env.endpoint['password']]
        if service_url:
            self.secrets.append(service_url)
            try:
                parsed = urlsplit(service_url)
                if parsed.hostname:
                    port = parsed.port or (443 if parsed.scheme == 'https' else 80)
                    self.secrets.extend([f'{parsed.scheme}://{parsed.hostname}:{port}',
                                         f'{parsed.hostname}:{port}', parsed.hostname])
            except ValueError:
                pass
        self.secrets = sorted(set(self.secrets), key=len, reverse=True)
        self.messages = []
        self.annotations = []
        self.spool = env.spool
        self.checked = 0
        # Setup has already saved the probe separately.
        self.exported = set(range(1, self.count() + 1))
        self.redactions = 0

    def clean(self, raw):
        for value in self.secrets:
            if value:
                for variant in {value, json.dumps(value)[1:-1]}:
                    if variant in raw:
                        self.redactions += 1
                        raw = raw.replace(variant, '[redacted]')
        return raw

    def write(self, path, data):
        def scrub(value):
            if isinstance(value, dict):
                return {k: scrub(v) for k, v in value.items()}
            if isinstance(value, list):
                return [scrub(v) for v in value]
            return self.clean(value) if isinstance(value, str) else value
        jwrite(path, scrub(data))

    def msg(self, msg, t, direction='received'):
        item = dict(at=t, direction=direction, message=msg)
        self.messages.append(item)
        if msg.get('type') == 'annotate':
            self.annotations.append(item)

    def count(self):
        return len(list(self.spool.glob('*.meta')))

    def read(self, n, suffix, default=''):
        p = self.spool / f'{n}.{suffix}'
        return p.read_text(errors='replace') if p.is_file() else default

    def final_status(self, last):
        # A backup is numbered last even when the original supplied the reply
        # or the error that reached the retry policy.
        primary = json.loads(self.read(last, 'meta')).get('backup_of')
        if primary and self.read(primary, 'selected'):
            return self.read(primary, 'status')
        return self.read(last, 'status')

    def observe_model(self, index, raw, api):
        if index not in self.response_models:
            name = response_model(raw, api)
            # Counts use names as dictionary keys, which write() does not scrub.
            if name and ('[redacted]' in name or self.clean(name) != name):
                name = None
            self.response_models[index] = name
        return self.response_models[index]

    def finished_models(self, start, last):
        # A later event can override response.created. Only announce finished replies.
        for n in range(start + 1, last + 1):
            if n in self.response_models or not (self.spool / f'{n}.end').is_file():
                continue
            try:
                raw = (self.spool / f'{n}.wire').read_bytes()
            except FileNotFoundError:
                raw = b''
            except OSError:
                continue  # Archive can still read the trace at the end of the trial.
            name = self.observe_model(n, raw, self.api)
            if name:
                yield name

    def capture(self, dest, label, index):
        record = json.loads(self.read(index, 'meta'))
        if self.read(index, 'selected'):
            record['selected'] = True
        body = json.loads(self.read(index, 'body'))
        saved = pictures(body, dest, label)
        wire = self.spool / f'{index}.wire'
        raw = wire.read_bytes() if wire.exists() else b''
        for secret in self.secrets:
            for value in {secret, json.dumps(secret)[1:-1]}:
                if value and value.encode() in raw:
                    self.redactions += 1
                    raw = raw.replace(value.encode(), b'[redacted]')
        (dest / (label + '.reply')).write_bytes(raw)
        name = self.observe_model(index, raw, self.api or ('responses' if 'input' in body else 'chat'))
        record.update(pictures=saved, body=body, status=self.read(index, 'status') or None,
                      reply=label + '.reply', response_model=name, text=self.read(index, 'text'),
                      usage=json.loads(self.read(index, 'usage', 'null')),
                      ended=json.loads(self.read(index, 'end', 'null')))
        return record

    def recover(self):
        for n in range(1, self.count() + 1):
            if n not in self.exported:
                dest = self.folder / 'interrupted'
                dest.mkdir(parents=True, exist_ok=True)
                label = f'r{n:04}'
                self.write(dest / (label + '.json'), self.capture(dest, label, n))
                self.write(dest / 'messages.json', self.messages)

    def archive(self, dest, start, messages, tasks=(), capped=False):
        dest.mkdir(parents=True, exist_ok=True)
        self.write(dest / 'messages.json', messages)
        count = self.count() - start
        if self.model:
            # The mock may have written into the losing socket just before
            # cancellation. Only the selected reply reaches the text trace.
            discarded = set()
            for n in range(start + 1, start + count + 1):
                primary = json.loads(self.read(n, 'meta')).get('backup_of')
                if primary and self.read(primary, 'selected'):
                    discarded.add(n)
                elif primary and self.read(n, 'selected'):
                    discarded.add(primary)
            # A limit stop may cancel the last request before the listener
            # receives it or while the reply is still in flight.
            missing = count - len(self.model.records)
            if missing and not (capped and missing == 1):
                raise RuntimeError('model and manager request totals differ')
            self.write(dest / 'scripted.json', self.model.records)
        rounds = {}
        records = []
        for j in range(1, count + 1):
            n = start + j
            label = f'r{j:04}'
            observed = self.model.records[j - 1] if self.model and not (capped and j == count) else None
            record = self.capture(dest, label, n)
            if observed:
                images = [p['file'] for p in record['pictures']]
                if (not observed.get('auth_ok') or 'harness_error' in observed
                        or images != observed['pictures'] or any(
                            (dest / f).read_bytes() != (self.model.folder / f).read_bytes() for f in images)):
                    raise RuntimeError('scripted evidence mismatch')
                text = ''.join(p['text'] for p in observed['pieces'])
                if n in discarded:
                    if record['text'] or record['usage'] is not None:
                        raise RuntimeError('discarded request produced text or usage')
                elif observed['pieces'] and record['text'].rstrip('\n') != text.rstrip('\n'):
                    raise RuntimeError('scripted reply mismatch')
                self.checked += 1
            if tasks:
                task, turn = record['task'], record['turn']
                if task not in tasks:
                    raise RuntimeError('attempt assigned to a different task')
                key = task, turn
                if key not in rounds:
                    timing = {k: None for k in FIELDS}
                    path = self.spool / f't{task}-{turn}.timing'
                    # A blank request cancelled before the first reply may have no timing yet.
                    if path.is_file() or (record['pictures'] and not blank_picture(record['body'])):
                        timing.update(json.loads(path.read_text()))
                    number = len(rounds) + 1 if len(tasks) > 1 else turn
                    rounds[key] = dict(turn=number, attempts=[], **timing)
                rounds[key]['attempts'].append(n)
                if len(tasks) > 1:
                    record['trial_turn'] = rounds[key]['turn']
            self.write(dest / (label + '.json'), record)
            self.exported.add(n)
            records.append(dict(attempt=n, record=label + '.json', pictures=len(record['pictures'])))
        self.write(dest / 'index.json', records)
        return list(rounds.values())
