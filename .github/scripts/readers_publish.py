"""Copy the approved "Fellow readers" from the plugin on the blog to readingroomapp.com (the gh-pages checkout).
usage: python readers_publish.py <api url> <gh-pages folder>
Writes lists/readers.json (for the page and the app) and lists/readers.opml (to follow the whole list).
If the blog doesn't answer, nothing changes."""
import json, sys, pathlib, datetime, urllib.request
from urllib.parse import urlparse
from xml.sax.saxutils import escape, quoteattr

api, out = sys.argv[1], pathlib.Path(sys.argv[2]) / 'lists'
try:
    req = urllib.request.Request(api, headers={'User-Agent': 'readingroomapp.com readers list', 'Accept': 'application/json'})
    data = json.load(urllib.request.urlopen(req, timeout=30))
    readers = data['readers']
    assert isinstance(readers, list)
except Exception as e:  # plugin not installed yet, or the blog is down: keep what's published
    print(f'::notice::Readers list not updated: {e}')
    sys.exit(0)

def web(u):
    u = str(u or '').strip()
    p = urlparse(u)
    return u if p.scheme in ('http', 'https') and p.netloc else ''

clean = []
for r in readers:
    site, feed = web(r.get('site')), web(r.get('feed'))
    name = str(r.get('name') or '').strip()[:60]
    if not site or not name:
        continue
    clean.append({'name': name, 'site': site, 'feed': feed, 'line': str(r.get('line') or '').strip()[:90],
                  'topics': [str(t)[:20] for t in (r.get('topics') or [])][:3], 'joined': str(r.get('joined') or '')[:30]})

out.mkdir(parents=True, exist_ok=True)
old = out / 'readers.json'
prev = json.loads(old.read_text())['readers'] if old.exists() else None
if prev == clean:
    print('No change.')
    sys.exit(0)
now = datetime.datetime.now(datetime.timezone.utc).strftime('%a, %d %b %Y %H:%M:%S GMT')
old.write_text(json.dumps({'readers': clean, 'count': len(clean)}, ensure_ascii=False, indent=1) + '\n')
rows = '\n'.join(
    f'    <outline type="rss" text={quoteattr(r["name"])} title={quoteattr(r["name"])} xmlUrl={quoteattr(r["feed"] or r["site"].rstrip("/") + "/feed/")} htmlUrl={quoteattr(r["site"])}'
    + (f' description={quoteattr(r["line"])}' if r['line'] else '') + '/>' for r in clean)
(out / 'readers.opml').write_text(f'''<?xml version="1.0" encoding="UTF-8"?>
<opml version="2.0">
  <head>
    <title>Fellow readers</title>
    <dateModified>{escape(now)}</dateModified>
    <ownerName>The Reading Room</ownerName>
    <docs>https://readingroomapp.com/lists/readers/</docs>
  </head>
  <body>
{rows}
  </body>
</opml>
''')
print(f'Published {len(clean)} readers.')
