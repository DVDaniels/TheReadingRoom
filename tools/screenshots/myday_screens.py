# Needs the test harness from project files test-dec5/harness (harness.py with TT_PAGE, data.py from tools/screenshots).
"""My Day App Store screens: the planner with made-up plans (no real people)."""
import os, sys, json
from datetime import datetime, timedelta, timezone
sys.path.insert(0, '/home/user/tt')
os.environ['TT_PAGE'] = 'myday.html'
import harness as H, data
from playwright.sync_api import sync_playwright
OUT = '/home/user/tt/out/store'; os.makedirs(OUT, exist_ok=True)
ET = timezone(timedelta(hours=-5))
now = data.NOW.astimezone(ET); today = now.date(); k = today.isoformat()
def at(h, m=0, d=0): return datetime(today.year, today.month, today.day, h, m, tzinfo=ET).timestamp() + d * 86400
ev = lambda i, t, s, e, cal='Home', loc='': dict(id=f'e{i}', title=t, start=s, end=e, all_day=False, location=loc, calendar=cal, birthday=False)
rem = lambda i, t, due=None: dict(id=f'r{i}', title=t, due=due, list='My Day', priority=0, at=at(8))
DAY = dict(calendar='granted', reminders='granted', events=[
    ev(1, 'Morning run', at(6, 30), at(7, 15)),
    ev(2, 'Farmers market', at(8, 30), at(9, 30), loc='Main Street'),
    ev(3, 'Write: chapter 4 draft', at(10), at(12), 'Work'),
    ev(4, 'Lunch with Sam', at(12, 30), at(13, 30), loc='Corner Café'),
    ev(5, 'Garden: plant the bulbs', at(14, 30), at(15, 30)),
    ev(6, 'Family dinner', at(18), at(19, 30)),
  ], todo=[rem(1, 'Finish chapter 4 draft', at(9)), rem(2, 'Pick up the dry cleaning', at(9)), rem(3, 'Pay the water bill', at(9))],
  undated=[rem(4, 'Order a birthday gift for Mia'), rem(5, 'Book the dentist'), rem(6, 'Back up the photo library')], undated_total=3, done=[])
G = [dict(id='g1', acct='Physical', title='Run a half marathon', kind=''), dict(id='g2', acct='Creative', title='Finish the novel’s first draft', kind='count', target=20, done=4),
     dict(id='g3', acct='Home', title='Redo the back garden', kind=''), dict(id='g4', acct='Mind', title='Read 24 books', kind='count', target=24, done=19),
     dict(id='g5', acct='Family', title='Sunday dinners together', kind='habit', target=40)]
PREFS = dict(day=dict(cal=True, rem=True, list='My Day'),
  compass=dict(goals=G, goalsYear=today.year, why='Make the days count, one at a time.', season='2026',
               rituals=dict(m=['Stretch for 10 minutes', 'Look at today’s calendar', 'Pick the Big 3'], s=['Clear the inbox', 'Review tasks'], d=['Plan tomorrow', 'Tidy the desk'], e=['Read for 30 minutes', 'Write tonight’s win', 'Phone away by 10']), readRit='off'),
  projects=[dict(id='p1', n='Novel: first draft', due=(today + timedelta(days=120)).isoformat(), pct=20, goal='g2'),
            dict(id='p2', n='Back garden', due=(today + timedelta(days=150)).isoformat(), pct=35, goal='g3'),
            dict(id='p3', n='Half marathon training', due=(today + timedelta(days=90)).isoformat(), pct=45, goal='g1'),
            dict(id='p4', n='Photo albums for 2026', due=(today + timedelta(days=30)).isoformat(), pct=60)],
  mydays={k: dict(b3=[dict(t='Finish chapter 4 draft', id='r1'), dict(t='Plant the tulip bulbs', done=True), dict(t='Call Mom about the holidays')],
                  rm={'0': True, '1': True}, win='', notes=[])})
IAP = dict(owned={'com.daviddaniels.myday.unlock': 1}, products=[])
init = 'window.__PREFS=%s; window.__DAY=%s; window.__IAP=%s;' % (json.dumps(PREFS), json.dumps(DAY), json.dumps(IAP))
H.build(); H.serve()
TABS = ['day', 'week', 'rituals', 'goals', 'projects', 'year']
with sync_playwright() as p:
    b = H.launch(p)
    devs = [('iphone', 430, 932, 'ios', 3), ('ipad', 1194, 834, 'ios', 2), ('mac', 1280, 800, 'macos', 2)]
    only = sys.argv[1:] or [d[0] for d in devs]
    for dev, w, h, plat, sc in devs:
        if dev not in only: continue
        ctx, pg, errs = H.new_page(b, w, h, plat, None, scale=sc, init=init)
        pg.wait_for_timeout(1500)
        for t in TABS:
            pg.evaluate("t => { const b = document.querySelector(`#mdNav [data-tab=${t}]`) && getComputedStyle(document.querySelector('#mdNav')).display !== 'none' && document.querySelector('.rail').offsetParent ? document.querySelector(`#mdNav [data-tab=${t}]`) : document.querySelector(`[data-pl=tab][data-tab=${t}]`); b?.click(); }", t)
            pg.wait_for_timeout(600)
            pg.screenshot(path=f'{OUT}/{dev}-{t}.png')
        print(dev, 'errors:', errs[:5])
        ctx.close()
