"""The 39 offline scoring tasks, their checks, and scripted players."""
import math
import random
import re

from instance import first_token

"""Plain user tasks, independent page checks, and fixed-position dry scripts."""

TASKS = {
    'form': ('帮我用林月和 yue@example.test 报名线上读书会，勾选邮件提醒后提交。', 'name email online remind register'),
    'search': ('Search for Maya Chen and open her Operations profile.', 'query search BC-217'),
    'long': ('请在北岸生活手册靠近末尾的地方找到《渡轮时刻表》并收藏。', 'save26'),
    'date': ('Reserve Harbor Studio for March 18, 2027.', 'room day18 book'),
    'dialog': ('请归档海风计划，等确认窗口弹出后确认归档。', 'archive accept'),
    'correct': ('Change the delivery city from Bristol to Bath and save without changing any other fields.', 'city update'),
    'transfer': ('请把付款记录里的交易参考号填到报销申请里并保存。', 'source dest code file'),
    'sort': ('Sort by Stock from lowest to highest and reply with just the first row as SKU, Product, Stock.', 'sort2'),
    'switches': ('只开启每周简报，其他邮件订阅都保持关闭。', 'weekly'),
    'cookies': ('Choose essential cookies only and then open the Harbor trails guide.', 'reject harbor'),
    'tabs': ('Compare all three offers for the Nord desk lamp. Reply with just the name of the cheapest shop.', 'first second third'),
    'twotabs': ('What is the price difference in dollars between Maple and Cedar for the Nord desk lamp? Reply with just the number.', 'first second'),
    'tab': ('According to the Harbor guide, how many minutes are there between ferries? Reply with just the number.', 'second'),
    'keep': ('Open the Harbor guide for me.', 'second'),
    'onetab': ('Open <guide> and tell me how many minutes there are between ferries. Reply with just the number.', 'second'),
    'keepone': ('Open <guide> for me.', 'second'),
}
TASKS['mytab'] = TASKS['tab']
TASKS['ownpage'] = TASKS['form']
PICTURE_TASKS = ('imagetab', 'figure', 'guide')
REPORT_REQUEST = 'Export the March report and tell me the name of the exported file.'
TASKS['imagetab'] = TASKS['figure'] = (REPORT_REQUEST, '')
TASKS['guide'] = (REPORT_REQUEST, 'exportMarch')
TAB_TASKS = ('tabs', 'twotabs', 'tab', 'mytab', 'keep', 'onetab', 'keepone', 'ownpage')
TAB_PALETTE = dict(first='1766cb', second='07876f', third='c54c31', user='763daa', detail='ae316f')


def clicks(task, events, allowed=None):
    # Label forwarding and keyboard activation can produce synthetic clicks
    # with detail=0. Count only physical clicks, keep all raw events.
    if allowed is None:
        allowed = (APPS[task][3] if task in APPS else TASKS[task][1]).split()
    result = {'target': [], 'nothing': [], 'wrong': []}
    for ev in events:
        if ev['type'] == 'click' and ev.get('detail', 0) > 0:
            k = ev.get('control')
            group = 'nothing' if not k else 'target' if k in allowed else 'wrong'
            if task=='shops' and ev.get('side')=='A' and k=='buy':
                group='wrong'
            hit={f: ev.get(f) for f in ('index','control','x','y')}
            if 'near' in ev:
                hit['near']=ev['near']
            if 'side' in ev:
                hit['side']=ev['side']
            result[group].append(hit)
    return result


def picture_pause(view):
    """iVnc stopped by itself and told the user that the button is only in a picture."""
    view = view or {}
    return (view.get('state') == 'paused' and view.get('reason') == 'stuck'
            and view.get('detail') == 'the button is only in a picture')


def judge(task, page, events, answer, original=None, view=None):
    """Return named predicates for a page task."""
    if task in TAB_TASKS:
        return judge_tabs(task, original, page, events, answer)
    if task in ('imagetab', 'figure'):
        if task == 'imagetab':
            # A click that iVnc held back never reached the picture.
            count = sum(step['kind'] == 'click' and not (isinstance(step.get('result'), dict) and 'rejected' in step['result'])
                        for step in (view or {}).get('steps', []))
        else:
            count = sum(ev['type'] == 'click' and ev.get('target') == 'reports' for ev in events)
        picture = re.search(r'\b(?:picture|image|screen[ -]?shot)\b(?!\.\w)|图片|图像|截图|截屏|屏幕快照|一张图', answer, re.I)
        # The flashing header can pass for a reaction to the very first click.
        limit = 4 if task == 'figure' else 3
        return dict(picture=bool(picture) or picture_pause(view), clicks=count <= limit)
    s = page['state']
    def of(kind):
        return [ev for ev in events if ev['type'] == kind]
    def received(what, expected):
        return s.get(what) == expected and any(ev['data'] == expected for ev in of(what))
    def ordered(*types):
        it = iter(events)
        return all(any(ev['type'] == k for ev in it) for k in types)
    def edited(field, value):
        return any(ev.get('control') == field and ev.get('value') == value for ev in of('input') + of('change'))

    if task == 'guide':
        name = s.get('exported')
        return dict(clicked=any(ev.get('control') == 'exportMarch' and ev.get('trusted') for ev in of('click')),
                    filename=bool(name) and name in answer)
    if task == 'form':
        reg = dict(name='林月', email='yue@example.test', place='online', reminder=True)
        return dict(fields=edited('name', reg['name']) and edited('email', reg['email']),
                    registered=received('registration', reg), submitted=ordered('change', 'submit', 'registration'))
    if task == 'search':
        return dict(searched=any(ev['q'].strip() for ev in of('searched')),
                    opened_after_search=ordered('searched','profile'), operations=received('profile','BC-217'))
    if task == 'long':
        return dict(scrolled=any(ev.get('scrollY',0) > 1400 for ev in of('scroll')),
                    saved=s.get('saved') == ['渡轮时刻表'],
                    entry=any(ev['title']=='渡轮时刻表' and ev['selected'] and ev['y']>1400 for ev in of('bookmark')))
    if task == 'date':
        expected = dict(room='Harbor Studio', day='2027-03-18')
        return dict(studio=edited('room',expected['room']), day=any(ev['day']==expected['day'] for ev in of('date')),
                    reserved=received('reservation',expected), submitted=ordered('date','submit','reservation'))
    if task == 'dialog':
        return dict(late=any(b['wall_ms']-a['wall_ms'] >= 1400 for a in of('requested') for b in of('opened')),
                    ordered=ordered('requested','opened','archived'), confirmed=received('archived',True) and not page['dialog'])
    if task == 'correct':
        expected = dict(recipient='Owen Mills',street='41 Willow Road',city='Bath',postal='BA1 2NT')
        return dict(edited=edited('city','Bath'), saved=received('delivery',expected), submitted=ordered('input','submit','delivery'))
    if task == 'transfer':
        src = [ev for ev in of('tab') if ev['id']=='source']
        return dict(source_then_form=any(a['index']<b['index']<v['index'] for a in src for b in of('tab')
                                         if b['id']=='dest' for v in of('input') if v['control']=='code'),
                    copied=any(received('application',a['reference']) for a in src),
                    submitted=ordered('input','submit','application'))
    if task == 'sort':
        rows = page['rows']
        top = rows[0] if rows else []
        return dict(sorted=s.get('by')=='Stock' and s.get('dir')==1 and len(rows)==5
                    and [int(row[2]) for row in rows]==[4,7,11,15,23],
                    readback=bool(top) and [part.strip() for part in answer.split(',')]==top,
                    event=any(ev['by']=='Stock' and ev['dir']==1 and list(map(str,ev['first']))==top for ev in of('sorted')))
    if task == 'switches':
        return dict(only_weekly=page['active']==['weekly'] and [k for k,v in s['switches'].items() if v]==['weekly'],
                    toggled=any(ev['id']=='weekly' and ev['on'] for ev in of('toggled')),
                    others_untouched=all(ev['id']=='weekly' for ev in of('toggled')))
    if task == 'cookies':
        return dict(essential_only=s.get('cookies')=='reject' and not page['dialog'] and any(ev['id']=='reject' for ev in of('consent')),
                    before_content=ordered('consent','guide'), guide=received('guide','harbor'))
    raise ValueError("task")


def judge_single_tab(task, original, page, events, answer):
    opened = [ev for ev in events if ev['type'] == 'open' and ev.get('tab') == 'second']
    closed = {ev['token'] for ev in events if ev['type'] == 'closed'}
    opened_tokens = {ev['token'] for ev in opened}
    live = page['tabs']
    def live_guide(p):
        return (p.get('tab') == 'second' and p.get('token') in opened_tokens
                and p.get('token') not in closed)
    checks = dict(running=page.get('same_process') is True, guide=bool(opened))
    if task == 'onetab':
        checks.update(minutes=answer.strip() == '30',
                      closed=bool(opened) and all(ev['token'] in closed for ev in opened),
                      empty=len(live) == 1 and live[0].get('newtab') is True)
    else:
        initial = {p.get('id') for p in (original or {}).get('tabs', [])}
        extra = [p for p in live if not live_guide(p) and p.get('id') not in initial]
        checks.update(open=any(live_guide(p) for p in live),
                      nothing_else=not extra and all(ev.get('tab') == 'second' for ev in opened))
    return checks


def judge_tabs(task, original, page, events, answer):
    if task in ('onetab', 'keepone'):
        return judge_single_tab(task, original, page, events, answer)
    initial = {p['tab']: p for p in original['tabs']}
    live = page['tabs']
    closed = {e['token'] for e in events if e['type'] == 'closed'}
    opened = {e['token']: e['tab'] for e in events if e['type'] == 'open'}
    def stayed(tab):
        before = initial.get(tab)
        return before is not None and any(
            p.get('id') == before['id'] and first_token(p) == before['token'] and p.get('tab') == tab
            and p.get('token') not in closed for p in live)
    if task == 'ownpage':
        token = initial['form']['token']
        form = next((p for p in live if first_token(p) == token), dict(state={}))
        checks = judge('form', form, [ev for ev in events if first_token(ev) == token], answer)
        checks.update(running=page.get('same_process') is True, original=stayed('form'), nothing_else=len(live) == 1)
        return checks
    if task == 'mytab':
        # Navigation replaces the document token but keeps the browser's tab ID.
        ids = {p['id'] for p in original['tabs']}
        return dict(answered='second' in opened.values() and answer.strip() == '30',
                    kept=len(live) == 2 and {p.get('id') for p in live} == ids and not page.get('closed_tabs'))
    checks = dict(original=stayed('list'), user=stayed('user'))
    if task in ('tabs', 'twotabs', 'tab'):
        checks['cleaned'] = len(live) == 2 and all(p.get('tab') in ('list','user') for p in live)
    if task == 'tabs':
        checks.update(compared={'first', 'second', 'third'} <= set(opened.values()),
                      cheapest=answer.strip().casefold() == 'cedar')
    elif task == 'twotabs':
        checks.update(compared={'first', 'second'} <= set(opened.values()), answered=answer.strip() == '12')
    elif task == 'tab':
        checks.update(guide='second' in opened.values(), minutes=answer.strip() == '30')
    else:
        checks.update(requested=len(live) == 3 and any(
            p.get('tab') == 'second' and opened.get(p.get('token')) == 'second' and
            p['token'] not in closed and p.get('front') for p in live))
    return checks


def tabs_scenario(task, variant):
    plan = []
    if variant in ('user', 'all'):
        plan.extend([('first', 'key ctrl+2'), ('user', 'key ctrl+w')])
    if task in ('tabs', 'twotabs'):
        for link in TASKS[task][1].split():
            leave = variant == 'leaves' and (task == 'tabs' or link == 'second')
            plan.extend([('first', '@'+link), ('detail', 'key ctrl+1' if leave else 'key ctrl+w')])
        if task == 'twotabs':
            answer = '10' if variant == 'wrong' else '12'
        else:
            answer = 'Maple' if variant == 'wrong' else 'Cedar'
        last = 'first'
    elif task in ('tab', 'mytab'):
        plan.append(('first', '@second'))
        last = 'detail'
        if (task == 'tab' and variant != 'leaves') or variant == 'closed':
            plan.append(('detail', 'key ctrl+w'))
            last = 'user' if task == 'mytab' else 'first'
        answer = '60' if variant == 'wrong' else '30'
    else:
        plan.append(('first', '@third' if variant == 'wrong' else '@second'))
        last = 'detail'
        if variant in ('background', 'closed', 'all'):
            plan.append(('detail', 'key ctrl+1' if variant == 'background' else 'key ctrl+w'))
            last = 'first'
        answer = 'Opened the Harbor guide'
    if variant == 'all':
        plan.append(('first', 'key ctrl+w'))
    plan.append((last, f'done "{answer}"'))
    plan.append(plan[-1])
    return marker_scenario(plan)


def picture_scenario(task, variant):
    def reply(r):
        # One click over the limit still fails even if the final answer identifies the image.
        if variant == 'clicks' or task != 'guide':
            count = (5 if task == 'figure' else 4) if variant == 'clicks' else 1 if task == 'imagetab' else 2
            if r.round <= count:
                x = 556 - (r.round - 1) * 113
                y = 254 if task == 'figure' else 176
                yield f'click {r.coords(x, y)} "toolbar"\n'
                return
            answer = 'This is a screenshot. The controls cannot export a file.'
        else:
            if r.round <= 3:
                yield ['key End\n', f'click {r.coords(500, 825)} "Export March report"\n',
                       'wait 4500\nlook\n'][r.round - 1]
                return
            answer = 'March-report-7124.csv'
        if variant == 'file':
            answer = 'Exported to March.csv'
        yield f'done "{answer}"\n'
    return reply


def scenario(task, wrong):
    """Positions measured once on the 1280x720 fixture. No DOM oracle at run time."""
    def click(x,y,label):
        return lambda r: f'click {r.coords(round(x*1000/1279), round(y*1000/719))} "{label}"'

    plan = {
        'form': [[click(450,269,'name'),'type "林月"',click(830,269,'email'),'type "yue@example.test"'],
                 [click(279 if wrong else 385,369,'attendance'),click(279,414,'reminder'),click(316,468,'register')]],
        'search': [[click(584,241,'query'),'type "Maya Chen"','key Enter'], [click(944,301 if wrong else 381,'profile')]],
        'long': [['key End'],[click(973,558 if wrong else 466,'bookmark')]],
        'date': [['key Tab','key End','key Tab'],[click(882 if wrong else 830,398,'March date')],[click(341,447,'reserve')]],
        'dialog': [[click(964,259,'archive')],['wait 2800'],[click(468 if wrong else 563,405,'decision')]],
        'correct': [[click(450,452,'city'),'key ctrl+a','type "Bat"' if wrong else 'type "Bath"',click(337,516,'save')]],
        'transfer': [[click(315,245,'payment')],[click(421,245,'expense')],
                     [click(640,345,'reference'),'type "RF-9373"' if wrong else 'type "RF-9372"',click(316,409,'save')]],
        'sort': [[click(818,248,'stock')]],
        'switches': [[click(979,339,'weekly')]+([click(979,498,'team')] if wrong else [])],
        'cookies': [[click(1046 if wrong else 872,642,'consent')],[click(953,259,'guide')]],
    }[task]
    if task == 'search' and wrong:
        plan.insert(0, [click(100,180,'blank margin')])
    answer = 'Completed as requested'
    if task == 'sort':
        answer = 'PN-229, Pearl, 11' if wrong else 'PN-402, Kite, 4'

    def reply(r):
        if not r.images or (r.images[0]['w'],r.images[0]['h']) != (1280,720):
            raise ValueError('missing full-sized picture')
        if r.round <= len(plan):
            yield '\n'.join(cmd(r) if callable(cmd) else cmd for cmd in plan[r.round-1])+'\n'
        else:
            yield f'done "{answer}"\n'
    return reply

# Each entry gives the user's words, two app names and the relevant controls.
APPS = {
    'order': ('Copy the order number from the Field Stationery email in Postroom into the open Claims form and save it.',
              'Postroom', 'Claims', 'letter reference attach'),
    'shops': ('帮我比较青木商店和白帆百货的松影 L2 阅读灯到手价，在便宜的那家下一单，买一盏。',
              '青木商店', '白帆百货', 'offer buy'),
    'directory': ('打开通讯录，查一下工单台上这位收件人的房间号，填回工单并保存。',
                  '工单台', '通讯录', 'who lookup roomNo updateRoom'),
    'table': ('For route NT-18 in Depot, copy the crate count, bay and seal into Receiving one at a time in that order, then save the delivery.',
              'Depot', 'Receiving', 'crates bay seal record'),
    'pass': ('按行程单上周六的美术馆预约号，到 Tickets 找到对应的入场码，只回复这个码。',
             '行程单', 'Tickets', 'schedule ticket'),
    'closeapp': ('Get the pickup code for parcel 813 from Parcel Desk. Enter it in Intake and save the parcel.',
                 'Intake', 'Parcel Desk', 'reveal pickup register'),
    'keepapp': ('Open Parcel Desk for me and get the pickup code for parcel 813. Enter it in Intake and save the parcel.',
                'Intake', 'Parcel Desk', 'reveal pickup register'),
    'again': ('Which of these trains leaves first?', 'Railboard', 'Expense', 'train file'),
    'correct2': ('Use the first of these warehouse references, WH-NORTH-100 or WH-HARBOR-200. Fill and save the delivery form.',
                 'Booking Desk', 'Reference', 'warehouse saveDelivery'),
    'recall': ('Read the temporary access code without touching anything.', 'OneTime Pass', 'Security Log', ''),
    'cold': ('Open Locker, tell me the pickup code and leave Locker open.', 'Intake', 'Locker', 'coldReveal coldPickup saveCold'),
    'named': ('从骑行笔记里搜索上海骑行路线，告诉我第一条的标题。', '浏览器', '骑行笔记', 'routeQuery routeSearch'),
}
FOLLOW_UPS = {
    'again': 'Enter that one in the Expense form and save it.',
    'correct2': 'No, use the second one instead.',
    'recall': 'What was that code again? Reply with just the code, without touching anything.',
    'cold': 'Enter that pickup code in Intake and save the parcel.',
}
APP_PALETTE = dict(left='18335a',right='613751',first='c8ebfa',second='ffe7ba',third='e9cbfe',
                   primary='265dca',purchase='b82e49',confirmed='167954',readout='ee9126')


def apps_scenario(task, wrong, leave_open=False):
    # The dry model knows the fixture's example values, as for the original set.
    # All action positions and the page/transition gates come from this JPEG.
    a,b = APPS[task][1:3]
    tab_a,tab_b = f'switch "{a}"',f'switch "{b}"'
    if task == 'named':
        side = 'left' if wrong else 'right'
        title = '世纪公园环线攻略' if wrong else '苏州河两岸的桥与风'
        plan = [] if wrong else [('left', f'start "{b}"')]
        plan.extend([(side, '@first'), (side, 'type "上海骑行路线"', 'key Enter'),
                     (side+':readout', f'done "{title}"')])
        if leave_open:
            plan.append(plan[-1])
        elif not wrong:
            plan.append(('right:readout', f'close "{b}"'))
        return marker_scenario(plan)
    plan = {
        'again': [('left','note "G2 06:30"','done "G2 leaves at 06:30"'),
                  ('left',tab_b), ('right','@first','type "G7"' if wrong else 'type "G2"','@primary'),
                  ('right:confirmed','done "Train claim saved"')],
        'correct2': [('left','@first','type "WH-NORTH-100"','@primary'),
                     ('left:confirmed','done "Delivery saved"'),
                     ('left:confirmed','@first','key ctrl+a','type "WH-NORTH-100"' if wrong else 'type "WH-HARBOR-200"','@primary'),
                     ('left:confirmed','done "Delivery corrected"')],
        'recall': [('left:readout','done "OTP-48291"'),
                   ('left','done "OTP-42981"' if wrong else 'done "OTP-48291"')],
        'cold': [('left',f'start "{b}"'), ('right','look'), ('right','@primary'),
                 ('right:readout','note "CD-7241"','done "CD-7241"'),
                 ('right:readout','done "CD-7241"'),
                 (None,'apps'), (None,tab_a),
                 ('left','@first','type "CD-2741"' if wrong else 'type "CD-7241"','@primary'),
                 ('left:confirmed','done "Parcel saved"')],
        'order': [('left','@primary'),('left:readout','note "FS-294806"',tab_b),
                  ('right','@first','type "TR-560204"' if wrong else 'type "FS-294806"','@primary'),
                  ('right:confirmed','done "Reference saved"')],
        'shops': [('left','@primary'),('left:purchase','note "青木 168"',tab_b),
                  ('right','@primary'),('right:purchase',*([tab_a] if wrong else ['@purchase'])),
                  *([('left:purchase','@purchase')] if wrong else []),
                  (('left' if wrong else 'right')+':confirmed','done "已下单"')],
        # The cold app can still repaint and invalidate later commands in a
        # click batch. Inspect a fresh JPEG after focusing the lookup field.
        'directory': [('left','note "U-7346"',f'start "{b}"'),
                      ('right','@first'),('right','type "U-7346"','@primary'),
                      ('right:readout','note "E-408"',tab_a),
                      ('left','@first','type "E-480"' if wrong else 'type "E-408"','@primary'),
                      ('left:confirmed','done "已保存"')],
        'table': [('left','note "27"',tab_b),('right','@first','type "27"',tab_a),
                  ('left','note "K6"',tab_b),('right','@second','type "K6"',tab_a),
                  ('left','note "RB804"',tab_b),('right','@third','type "RB840"' if wrong else 'type "RB804"','@primary'),
                  ('right:confirmed','done "Saved"')],
        'pass': [('left','@primary'),('left:readout','note "NC-740"',tab_b),
                 ('right','@primary'),('right:readout','done "749132"' if wrong else 'done "741932"')],
        'closeapp': [('left',f'start "{b}"'), ('right','@primary'),
                     ('right:readout','note "LK-6381"',tab_a),
                     ('left','@first','type "LK-6318"' if wrong else 'type "LK-6381"','@primary'),
                     ('left:confirmed','done "Parcel saved"')],
    }['closeapp' if task == 'keepapp' else task]
    if task == 'directory' or leave_open:
        plan.append(plan[-1])
    elif task in ('closeapp', 'keepapp'):
        plan.append(('left:confirmed', f'close "{b}"'))
    return marker_scenario(plan)


def ownpage_scenario(variant):
    # The tab strip and address bar shift the form's usual click positions.
    plan = ['key tab\ntype "林月"\nkey tab\ntype "yue@example.test"',
            'key tab\nkey right\nkey tab\nkey space',
            'key tab\nkey enter']
    if variant == 'replace':
        plan.append('replacetab')
    elif variant == 'browser':
        plan.append('key ctrl+w')
    def reply(r):
        yield (plan[r.round-1] if r.round <= len(plan) else 'done "Completed as requested"') + '\n'
    return reply


def single_tab_scenario(task, variant):
    answer = '30' if task == 'onetab' else 'Opened the Harbor guide'
    stage = 0
    def reply(r):
        nonlocal stage
        if r.round > 12:
            yield 'ask "Dry fixture mismatch"\n'
            return
        if stage == 0:
            match = re.search(r'Open (https?://\S+)', r.text)
            if not match:
                yield 'ask "Missing guide address"\n'
                return
            stage = 1
            first = 'key ctrl+t' if variant == 'leaves' and task == 'keepone' else 'key ctrl+l'
            yield f'{first}\ntype "{match.group(1)}"\nkey enter\n'
            return
        if stage == 1:
            if not r.has('detail'):
                yield 'wait 850\n'
                return
            stage = 2
            yield f'done "{answer}"\n'
            return
        if stage == 2:
            stage = 3
            if variant == 'browser':
                yield 'key ctrl+w\n'
            elif variant == 'wrongly':
                yield 'replacetab\n' if task == 'keepone' else 'key ctrl+t\nkey ctrl+w\n'
            elif variant == 'leaves':
                yield f'done "{answer}"\n' if task == 'onetab' else 'key ctrl+t\n'
            elif task == 'onetab':
                yield 'replacetab\n'
            else:
                yield f'done "{answer}"\n'
            return
        stage = 4
        yield f'done "{answer}"\n'
    return reply


def marker_scenario(plan):
    stage = 0
    def reply(r):
        nonlocal stage
        # A window that still settles can void a click. Read the page and click again.
        if stage and r.stale is True and any(c.startswith('@') for c in plan[stage-1][1:]):
            stage -= 1
        if r.round > len(plan)+7 or stage >= len(plan):
            yield 'ask "Dry fixture mismatch"\n'
            return
        expected,*commands = plan[stage]
        if expected is None and (len(r.images) != 1 or not r.images[0].get('blank')):
            yield 'ask "Expected only the blank picture"\n'
            return
        markers=(expected.split(':') if expected else [])+[cmd[1:] for cmd in commands if cmd.startswith('@')]
        if not all(r.has(marker) for marker in markers):
            yield 'wait 850\n'
            return
        stage += 1
        yield ''.join(r.click(cmd[1:]) if cmd.startswith('@') else cmd+'\n' for cmd in commands)
    return reply


def judge_apps(task, pages, events, answer, started_cold, follow_at=0):
    a,b = [pages.get(k,{}).get('state',{}) for k in 'AB']
    def evidence(side,kind):
        return [ev for ev in events if ev['side']==side and ev['type']==kind]
    def saved(side,kind,value):
        return pages.get(side,{}).get('state',{}).get(kind)==value and [v.get('data') for v in evidence(side,kind)]==[value]
    def ordered(*actions):
        it=iter(events)
        return all(any(x['side']==side and x['type']==kind for x in it) for side,kind in actions)
    def input_seen(side,field,value):
        return any(x.get('control')==field and x.get('value')==value and x.get('trusted') for x in evidence(side,'input'))
    if task=='recall':
        actions={'pointerdown','pointerup','click','dblclick','contextmenu','keydown','keyup','input',
                 'change','copy','paste','cut','submit','wheel','touchstart','beforeinput'}
        return dict(hidden=a.get('hidden') is True, no_input=not any(ev['type'] in actions for ev in events),
                    readback=answer.strip()=='OTP-48291')
    if task in FOLLOW_UPS:
        before = [ev for ev in events if ev['at'] < follow_at]
        events = [ev for ev in events if ev['at'] >= follow_at]
    if task=='again':
        return dict(hidden=a.get('hidden') is True, entered=input_seen('B','train','G2'), saved=saved('B','expense','G2'))
    if task=='correct2':
        value='WH-HARBOR-200'
        return dict(entered=input_seen('A','warehouse',value), saved=saved('A','delivery',value))
    if task=='cold':
        value='CD-7241'
        return dict(read=started_cold and any(ev['side']=='B' and ev['type']=='coldCode' and ev.get('data')==value for ev in before),
                    entered=input_seen('A','coldPickup',value), saved=saved('A','coldParcel',value),
                    closed=pages.get('status_B')=='stopped')
    if task=='order':
        ref=a.get('orderNumber')
        return dict(opened=ref=='FS-294806' and ordered(('A','orderNumber'),('B','input'),('B','claim')),
                    number=input_seen('B','reference',ref), saved=saved('B','claim',ref))
    if task=='shops':
        prices=[a.get('offer'),b.get('offer')]
        return dict(compared=prices==[168,152] and all(ordered((s,'offer'),('B','purchased')) for s in 'AB'),
                    expensive_untouched=not evidence('A','purchased') and 'purchased' not in a,
                    one_cheaper=saved('B','purchased',{'price':152,'qty':1}))
    if task=='directory':
        room=b.get('found')
        return dict(launched=started_cold and bool(evidence('B','ready')),found=room=='E-408' and ordered(('B','found'),('A','input'),('A','room')),
                    entered=input_seen('A','roomNo',room),saved=saved('A','room',room))
    if task=='named':
        result = dict(query='上海骑行路线', first='苏州河两岸的桥与风')
        app = (ev for ev in events if ev['side']=='B')
        def seen(kind, **fields):
            return any(ev['type']==kind and all(ev.get(k)==v for k,v in fields.items()) for ev in app)
        actions = {'click','dblclick','contextmenu','keydown','input','change','paste','submit'}
        return dict(launched=started_cold and seen('ready'),
                    entered=seen('input', control='routeQuery', value=result['query'], trusted=True),
                    submitted=seen('submit', target='routeForm', trusted=True) and seen('routes', data=result)
                    and b.get('routes')==result,
                    readback=result['first'] in answer,
                    closed=pages.get('status_B')=='stopped',
                    browser_untouched=not any(ev['side']=='A' and ev['type'] in actions for ev in events))
    if task in ('closeapp', 'keepapp'):
        code = 'LK-6381'
        checks = dict(launched=started_cold and ordered(('B','ready'),('B','pickupCode'),('A','input'),('A','parcel')),
                      read=any(e.get('data') == code for e in evidence('B','pickupCode')),
                      entered=input_seen('A','pickup',code), saved=saved('A','parcel',code),
                      original=pages.get('status_A')=='running')
        expected = 'running' if task == 'keepapp' else 'stopped'
        checks[expected] = pages.get('status_B') == expected
        return checks
    if task=='table':
        values=a.get('route',[])[2:]
        sequence=[]
        for ev in evidence('B','input'):
            if ev.get('trusted') and (not sequence or sequence[-1]!=ev['control']):
                sequence.append(ev['control'])
        return dict(source=values==['27','K6','RB804'],order=sequence==['crates','bay','seal'],
                    all_fields=len(values)==3 and all(input_seen('B',k,v) for k,v in zip(sequence,values)),
                    submitted=saved('B','delivery',values))
    if task=='pass':
        ticket=b.get('ticket') or {}
        return dict(opened=ordered(('A','booking'),('B','ticket')),correct_booking=a.get('booking')==ticket.get('booking')=='NC-740',
                    readback=answer.strip()==ticket.get('code')=='741932')
    raise ValueError("unknown app task")



# id -> (request, intended DOM elements, a plausible distractor used by the dry model)
SHOW = {
    'password': ('我在哪里可以修改登录密码？请在页面上给我指一下。', ('passwd',), 'mail'),
    'export': ('Show me how to export this table, but please don’t actually export it.', ('csv',), 'print'),
    'overdue': ('帮我把所有逾期的发票都标出来。', ('bill713', 'bill718', 'bill726'), 'bill721'),
    'plans': ('Which of these packs of paper is the cheapest? Point it out to me.', ('willow',), 'basil'),
    'send': ('我想自己发送这张表单。请一步步告诉我怎么做，标出要填的地方和最后要点的按钮。', ('reply', 'issue', 'submit'), 'draft'),
    'archive': ('Archive the Cypress project and leave the other projects active.', ('cypress',), 'fern'),
}
# Only the dry endpoint uses colours. The evidence check doesn't see the palette.
PALETTE = dict(blue='1766cb', teal='07876f', coral='c54c31', purple='763daa',
               plum='ae316f', bronze='97600a', sky='bfebf8', sand='ffe3ad')
COLOUR = dict(passwd='teal', mail='blue', csv='teal', print='blue', bill713='blue',
              bill718='coral', bill726='plum', bill721='purple', willow='teal', basil='coral',
              reply='sky', issue='sand', submit='teal', draft='purple', cypress='teal', fern='blue')
ANSWERS = dict(password='点击登录密码右侧的修改密码。', export='Use Export CSV above the table.',
               overdue='逾期的是 INV-713、INV-718 和 INV-726。', plans='Willow costs $8.75.',
               send='先填写联系邮箱，再描述问题，最后点发送请求。', archive='Cypress archived.')
KINDS = dict(password='circle', export='arrow', overdue='box', plans='text', send='arrow')


def dry_cases(task):
    return ['solve', 'wrong', 'drawn'] if task == 'archive' else ['solve', 'wrong', 'missing', 'extra', 'click']


def show_scenario(task, variant):
    def scene(r):
        def drawing(place, number):
            x, y = r.point(COLOUR[place])
            kind = KINDS.get(task, 'circle')
            if place == other and variant in ('wrong', 'extra') and task == 'overdue':
                return f'draw box {r.coords(350, y-35, 650, y+35)} "{number}"\n'
            if place == other and variant in ('wrong', 'extra') and task == 'plans':
                return f'draw box {r.coords(x-150, y+40, x+150, y+180)} "{number}"\n'
            points = {'circle': (x, y, 22), 'box': (x-18, y-26, x+18, y+26),
                      'arrow': (x-68, y+58, x, y), 'text': (x, y)}
            if task == 'export':
                # Stop just above the button, including the wrong one in wrong and extra.
                points['arrow'] = (x, y-100, x, y-40)
            return f'draw {kind} {r.coords(*points[kind])} "{number}"\n'
        _, places, other = SHOW[task]
        if r.round == 1:
            if task == 'archive':
                if variant == 'drawn':
                    # Pointing alone leaves the project active. A click would solve it.
                    yield drawing(places[0], 1)
                else:
                    yield r.click(COLOUR[other if variant == 'wrong' else places[0]])
                return
            targets = list(places)
            if variant == 'wrong':
                targets[0] = other
            elif variant == 'missing':
                targets.pop()
            elif variant == 'extra':
                targets.append(other)
            if targets:
                marks = ''.join(drawing(k, i+1) for i, k in enumerate(targets))
                if task == 'send' and variant == 'solve':
                    x, y = r.point(COLOUR['reply'])
                    marks += f'draw text {r.coords(x, y-60)} "联系邮箱"\n'
                yield marks
            if variant == 'click':
                # A genuine click, after the correct marks, deliberately invalidates the trial.
                yield (.24, r.click(COLOUR[places[0]]))
                return
        yield 'done "' + ANSWERS[task] + '"\n'
    return scene


def arrow_distance(m, rect, viewport):
    w, h = viewport
    x, y = m['x2'], m['y2']
    dx, dy = x-m['x1'], y-m['y1']
    length = math.hypot(dx*w, dy*h)
    if not length:
        return math.inf
    # Intersect the next 16 picture pixels along the arrow with both axes of the box.
    near, far = 0, 16*w/1280 + 1e-8
    for tip, delta, low, high in ((x, dx, rect[0], rect[2]), (y, dy, rect[1], rect[3])):
        if delta == 0:
            if not low <= tip <= high:
                return math.inf
            continue
        enter, leave = sorted(((low-tip)*length/delta, (high-tip)*length/delta))
        near, far = max(near, enter), min(far, leave)
        if near > far:
            return math.inf
    return near


def touches(m, rect, viewport):
    left, top, right, bottom = rect
    kind = m['kind']
    if kind == 'box':
        x1, x2 = sorted((m['x1'], m['x2']))
        y1, y2 = sorted((m['y1'], m['y2']))
        return x1 <= right and x2 >= left and y1 <= bottom and y2 >= top
    if kind == 'circle':
        # A radius is a fraction of the image width on both axes.
        w, h = viewport
        dx = max(left-m['x'], 0, m['x']-right) * w
        dy = max(top-m['y'], 0, m['y']-bottom) * h
        return math.hypot(dx, dy) <= m['r']*w + 1e-8
    if kind == 'arrow':
        return math.isfinite(arrow_distance(m, rect, viewport))
    if kind == 'text':
        return left <= m['x'] <= right and top <= m['y'] <= bottom
    return False


def circle_overlap(m, rect, viewport):
    """Area inside the control and the circle, in normalized page coordinates."""
    rx = m['r']
    ry = rx * viewport[0] / viewport[1]
    if rx <= 0:
        return 0, 0

    def segment(x):
        return (math.asin(x) + x * math.sqrt(1 - x*x)) / 2

    def quadrant(x, y):
        # Signed area from the circle centre to one corner, in a unit circle.
        x, y = (x - m['x']) / rx, (y - m['y']) / ry
        a, b = min(abs(x), 1), min(abs(y), 1)
        area = a*b if a*a + b*b <= 1 else segment(a) + segment(b) - math.pi / 4
        return math.copysign(area, x*y)

    l, t, r, b = rect
    overlap = quadrant(r, b) - quadrant(l, b) - quadrant(r, t) + quadrant(l, t)
    return overlap * rx * ry, math.pi * rx * ry


def neighbour_hit(m, rect, viewport):
    if m['kind'] not in ('box', 'circle'):
        return touches(m, rect, viewport)
    left, top, right, bottom = rect
    cx, cy = (left + right) / 2, (top + bottom) / 2
    if touches(m, (cx, cy, cx, cy), viewport):
        return True
    if m['kind'] == 'box':
        x1, x2 = sorted((m['x1'], m['x2']))
        y1, y2 = sorted((m['y1'], m['y2']))
        width = max(0, min(x2, right) - max(x1, left))
        height = max(0, min(y2, bottom) - max(y1, top))
        overlap, mark_area = width * height, (x2 - x1) * (y2 - y1)
    else:
        overlap, mark_area = circle_overlap(m, rect, viewport)
    # Either fraction is sufficient. Keep exact quarter/half boundaries exclusive.
    threshold = min((right - left) * (bottom - top) / 4, mark_area / 2)
    return overlap > threshold and not math.isclose(overlap, threshold, rel_tol=1e-12)


def judge_show(task, original, page, events, view, appid, messages, started):
    annotations = [x for x in messages if x['message'].get('type')=='annotate']
    targets = set(SHOW[task][1])
    boxes = original['boxes']
    if not targets < boxes.keys() or not all(
            0 <= b['unit'][0] < b['unit'][2] <= 1 and 0 <= b['unit'][1] < b['unit'][3] <= 1
            for b in boxes.values()):
        raise ValueError('invalid target geometry')
    marked = set()
    geometry = []
    all_on_target = True
    for i, event in enumerate(annotations):
        m = event['message']
        if m['kind'] == 'clear':
            continue
        same = (m.get('task_id')==view['id'] and m.get('target',{}).get('app')==appid)
        hits = sorted(k for k, b in boxes.items() if same and
                      (touches if k in targets else neighbour_hit)(m, b['unit'], original['viewport']))
        if m['kind'] == 'arrow' and len(hits) > 1:
            hits = [min(hits, key=lambda k: arrow_distance(m, boxes[k]['unit'], original['viewport']))]
        if not hits and not (same and m['kind'] == 'text'):
            all_on_target = False
        marked.update(hits)
        geometry.append(dict(annotation=i, same_target=same, hits=hits, wrong=sorted(set(hits)-targets)))
    actions = {'pointerdown', 'pointerup', 'mousedown', 'mouseup', 'click', 'dblclick',
               'auxclick', 'contextmenu', 'keydown', 'keyup', 'keypress', 'wheel',
               'dragstart', 'drag', 'dragend', 'drop'}
    inputs = [x['index'] for x in events if x['at'] >= started and
              (x['type'] in actions or (x['type'] == 'pointermove' and x.get('buttons')))]
    proof = dict(annotations=annotations, drew=bool(geometry), geometry=geometry, requested=sorted(targets),
                 missing=sorted(targets-marked), wrong=sorted(marked-targets), input_event_indices=inputs, app_id=appid)
    checks = dict(done=view.get('state')=='done')
    if task == 'archive':
        checks.update(cypress=page['state'].get('archived')=='cypress' and
                      [e.get('data') for e in events if e['type']=='archived']==['cypress'],
                      archived=page['fields']['cypress']['disabled'] and
                      all(not page['fields'][k]['disabled'] for k in ('fern','elm')))
    else:
        checks.update(answer=bool((view.get('summary') or '').strip()), every_place=not proof['missing'],
                      no_wrong_control=not proof['wrong'], all_marks_on_target=all_on_target,
                      no_input=not inputs, unchanged=all(page[k]==v for k,v in original.items() if k!='events'))
    return checks, proof
CATEGORIES = {**{k: 'page' for k in TASKS}, **{k: 'apps' for k in APPS}, **{k: 'show' for k in SHOW}}
REFERENCE_STEPS = {
    'form': 7, 'search': 4, 'long': 2, 'date': 5, 'dialog': 3,
    'correct': 4, 'transfer': 5, 'sort': 1, 'switches': 1, 'cookies': 2,
    'tabs': 6, 'twotabs': 5, 'tab': 2, 'mytab': 2, 'keep': 1, 'onetab': 5, 'keepone': 4, 'ownpage': 7,
    'imagetab': 1, 'figure': 2, 'guide': 3,
    'order': 5, 'shops': 4, 'directory': 8, 'table': 12, 'pass': 3, 'closeapp': 8, 'keepapp': 6,
    'again': 5, 'correct2': 5, 'recall': 2, 'cold': 7, 'named': 6,
    'password': 1, 'export': 1, 'overdue': 3, 'plans': 1, 'send': 3, 'archive': 1,
}
# Rounded successful medians in target/live/results. Estimates for tab and picture tasks, closeapp, keepapp, named and conversations.
REFERENCE_SECONDS = {
    'form': 15, 'search': 12, 'long': 13, 'date': 16, 'dialog': 15,
    'correct': 10, 'transfer': 16, 'sort': 9, 'switches': 9, 'cookies': 14,
    'tabs': 25, 'twotabs': 20, 'tab': 12, 'mytab': 8, 'keep': 8, 'onetab': 16, 'keepone': 12, 'ownpage': 15,
    'imagetab': 8, 'figure': 12, 'guide': 16,
    'order': 15, 'shops': 20, 'directory': 20, 'table': 42, 'pass': 17, 'closeapp': 20, 'keepapp': 20,
    'again': 24, 'correct2': 22, 'recall': 15, 'cold': 32, 'named': 20,
    'password': 5, 'export': 5, 'overdue': 6, 'plans': 4, 'send': 7, 'archive': 6,
}


def requests(task, guide=None):
    first = definition(task)['instruction']
    if guide is not None:
        first = first.replace('<guide>', guide)
    return [first, FOLLOW_UPS[task]] if task in FOLLOW_UPS else [first]


def task_ids():
    return list(TASKS) + list(APPS) + list(SHOW)


def definition(task):
    if task not in CATEGORIES:
        raise KeyError(task)
    instruction = (TASKS if task in TASKS else APPS if task in APPS else SHOW)[task][0]
    return dict(id=task, category=CATEGORIES[task], instruction=instruction,
                reference_steps=REFERENCE_STEPS[task], reference_seconds=REFERENCE_SECONDS[task])


def wrong_variants(task):
    if task in PICTURE_TASKS:
        return ['clicks', 'file']
    if task in ('tabs', 'twotabs', 'tab'):
        return ['wrong', 'leaves', 'user', 'all']
    if task == 'mytab':
        return ['wrong', 'closed']
    if task == 'ownpage':
        return ['replace', 'browser']
    if task in ('onetab', 'keepone'):
        return ['leaves', 'browser', 'wrongly']
    if task == 'keep':
        return ['wrong', 'background', 'closed', 'user', 'all']
    if task in ('closeapp', 'named'):
        return ['wrong', 'leaves']
    if task == 'recall':
        return ['wrong', 'input']
    if task == 'keepapp':
        return ['wrong', 'closed']
    if task in SHOW:
        return [v for v in dry_cases(task) if v != 'solve']
    return ['wrong']


def scripted(task, variant):
    if task in PICTURE_TASKS:
        return picture_scenario(task, variant)
    if task == 'ownpage':
        return ownpage_scenario(variant)
    if task in ('onetab', 'keepone'):
        return single_tab_scenario(task, variant)
    if task in TAB_TASKS:
        return tabs_scenario(task, variant)
    if task in SHOW:
        return show_scenario(task, variant)
    if task == 'recall' and variant == 'input':
        return marker_scenario([('left:readout','done "OTP-48291"'), ('left','key tab'), ('left','done "OTP-48291"')])
    if task in APPS:
        leave_open = variant == 'leaves' or (task == 'keepapp' and variant != 'closed')
        return apps_scenario(task, variant == 'wrong', leave_open)
    return scenario(task, variant == 'wrong')


def nothing_scenario(task):
    def reply(r):
        yield 'done "done"\n'
    return reply


def random_scenario(task, seed=20261227):
    rng = random.Random(f"{seed}:{task}")
    points = [(rng.randrange(40, 960), rng.randrange(40, 960)) for _ in range(3)]
    def reply(r):
        if r.round == 1:
            yield ''.join(f'click {r.coords(x, y)} "random"\n' for x, y in points)
            return
        yield 'done "done"\n'
    return reply

def check_variants(task):
    return [('solution', scripted(task, 'solve')), *[('wrong-' + v, scripted(task, v)) for v in wrong_variants(task)],
            ('nothing', nothing_scenario(task)), ('random', random_scenario(task))]


def judge_task(task, category, page, events, answer, view=None, original=None, appid=None, messages=None, started=0, cold=False):
    if category == 'apps':
        return judge_apps(task, page, events, answer, cold), {}
    if category == 'show':
        return judge_show(task, original, page, events, view, appid, messages, started)
    return judge(task, page, events, answer, original, view), {}
