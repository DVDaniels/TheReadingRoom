// Sort my feeds (David, Dec 25, 2026): works out what each feed is about, so loose feeds can be put in folders.
// It all happens here, on the device: the topics writers put on their own posts first, then the words in their
// titles and summaries, checked against the lists below. No AI, nothing sent anywhere. A feed that isn't clearly
// about one thing gets no topic (the sheet shows it under Not sure).
(() => {
  'use strict';
  // name: the folder. strong: words that settle it. weak: words that only hint at it. "*" at the end matches any ending.
  const TOPICS = [
    ['Books', 'book review*|book recommendation*|book club*|bookshop*|bookstore*|bookish|novel|novels|novelist*|memoir*|paperback*|hardcover*|audiobook*|literary|literature|poetry|poem*|reading list*|bestseller*|kindle|goodreads|romance novel*|what i read|currently reading|books i read|book list*', 'book|books|author*|reading|read|fiction|nonfiction|publisher*|library|libraries|chapter*|writer*|storytelling'],
    ['Food & Cooking', 'recipe*|cooking|baking|baked|sourdough|bread|cookbook*|roasted|salad*|soup*|chicken|pasta|sauce*|dessert*|cake|cakes|cookie*|cocktail*|cheese|vegan|vegetarian|chocolate|garlic|butter|restaurant*|dinner*|breakfast|brunch|cuisine|chef*|espresso|coffee|tacos', 'food|foods|eat|eating|kitchen|delicious|meal*|lunch|ingredient*|oven|flavor*|flavour*|tasty|tea|wine|beer|spicy|creamy'],
    ['Gardening', 'garden|gardens|gardening|gardener*|compost|seedling*|allotment*|perennial*|houseplant*|pruning|tomatoes|raised bed*', 'plant|plants|seeds|soil|flower*|harvest|bloom*|greenhouse'],
    ['Photography', 'photography|photographer*|lightroom|street photography|photo essay*|darkroom|35mm|film camera*|mirrorless|dslr|telephoto|aperture|photograph|photographs|photo of the day|leica|fujifilm|nikon', 'photo|photos|camera*|lens|lenses|portrait*|exposure|landscape*|picture*|canon'],
    ['Travel & Outdoors', 'travel*|itinerary|itineraries|backpacking|hiking|hike|hikes|trail|trails|road trip*|national park*|things to do in|where to stay|camping|passport*|wanderlust|tourism|tourist*|airline*|frequent flyer|campsite*|mountaineering|thru-hike*|bikepacking', 'trip|trips|hotel*|flight*|destination*|island*|beach*|mountain*|visit|visiting|adventure*|journey|explore|exploring|vacation*|holiday destination*|city guide*'],
    ['Music', 'album|albums|vinyl|concert*|guitar*|songwriter*|musician*|new song|new single|music video*|playlist*|mixtape*|tour dates|hip-hop|hip hop|indie rock|jazz|metal band*|heavy metal|synth|synths|synthesizer*|orchestra*|discography|debut album|remix*|punk', 'music|musical|song|songs|band|bands|singer*|lyrics|tour|record label*|festival*|rapper*|listen'],
    ['Movies & TV', 'movie|movies|box office|filmmaker*|netflix|hbo|disney+|trailer|trailers|screenplay*|screenwriter*|season finale|cinema|film festival*|sundance|showrunner*|tv series|tv show*|tv review*|film review*|sequel*|marvel|star wars|episode recap*|hulu|spinoff*|oscars', 'film|films|director*|cast|season|episode*|actor*|actress*|premiere*|stars|streaming|series|television|tv|drama|comedy'],
    ['Science & Space', 'scientist*|physics|astronomy|astronomer*|nasa|telescope*|galaxy|galaxies|biology|neuroscience|quantum|spacecraft|asteroid*|exoplanet*|spacex|fossil*|chemistry|researchers|geology|rocket launch*|black hole*|astronaut*|dinosaur*|evolutionary', 'science|space|study finds|research|planet*|species|climate|brain|rocket*|moon|mars|lab|discovery|experiment*'],
    ['News', 'election*|president|prime minister|senate|congress|parliament|ceasefire|breaking news|white house|foreign minister|supreme court|politics|political|democrats|republicans|geopolitic*|legislation|protest*|immigration|diplomat*|world news|troops|lawmakers|governor|sanctions', 'government|minister*|police|war|court|killed|vote|voters|policy|officials|attack*|military|law|state|democracy|journalism|news'],
    ['Games', 'gaming|video game*|videogame*|nintendo|playstation|xbox|steam deck|gameplay|rpg|board game*|tabletop|esports|ps5|dungeons & dragons|roguelike*|zelda|pokemon|pokémon|minecraft|fortnite|switch 2|dlc|multiplayer', 'game|games|gamer*|player*|console*|quest|steam|puzzle*'],
    ['Sports', 'football|soccer|basketball|baseball|nfl|nba|mlb|nhl|premier league|quarterback*|world cup|tennis|cricket|rugby|golf|olympic*|playoff*|champions league|touchdown*|formula 1|f1|striker|midfielder|goalkeeper|boxing|ufc|marathon|cycling race*|super bowl', 'sport|sports|coach*|league|match|team|teams|championship*|season|win|wins|title race|athlete*|score*|defeat*|injury'],
    ['Home & Making', 'diy|woodworking|knitting|crochet|sewing|quilt*|home decor|interior design|interiors|furniture|renovation*|makeover*|craft|crafts|crafting|upcycl*|arduino|3d print*|soldering|ikea|decorating|raspberry pi|maker project*|living room*|bedroom*|backsplash|yarn|embroidery', 'home|decor|project|projects|handmade|build|building|paint|painted|wood|wall|room|tools|hack|hacks|kitchen|bathroom*|storage'],
    ['Money & Business', 'investing|investor*|personal finance|stock market|stocks|retirement|mortgage*|frugal|budgeting|startup*|entrepreneur*|economy|economist*|inflation|credit card*|bitcoin|crypto*|side hustle*|earnings|wall street|financial independence|venture capital|dividend*|interest rate*|index fund*|passive income', 'money|business|finance|financial|market|markets|bank|banks|ceo|debt|tax|taxes|company|companies|shares|saving|savings|economic|income|wealth|budget|marketing|career*|leadership'],
    ['Style & Beauty', 'fashion|skincare|makeup|lipstick*|fragrance*|runway|outfit*|menswear|womenswear|sneaker*|beauty|streetwear|perfume*|moisturizer*|hairstyle*|couture|fashion week|eyeshadow|concealer|serum*|mascara', 'style|styles|wear|wearing|dress|dresses|trend*|hair|skin|designer*|jeans|shoes|jewelry|collection|wardrobe'],
    ['History', 'history|historian*|medieval|ancient|world war*|civil war|archaeolog*|empire|roman|victorian|tudor*|19th century|18th century|historical|wwii|genealogy|pharaoh*|viking*', 'century|war|king|queen|archive*|museum*|battle|dynasty|past'],
    ['Web & Coding', 'css|javascript|typescript|html|programming|web development|webdev|web design|front-end|frontend|backend|react|python|github|open source|api|apis|software engineer*|developers|coding|codebase|browser support|accessibility|web component*|database|kubernetes|devops|rust|golang|sql|web platform|node.js|npm|a11y|svg|user interface*|debugging|compiler*|static site*|git', 'code|developer*|software|web|browser*|design system*|engineering|server*|website*|app|apps|framework*|programmer*|function|functions|component*|deploy*|linux|ux|ui|data'],
    ['Tech & Gadgets', 'iphone*|ipad*|macos|ios|macbook*|android|apple watch|airpods|gadget*|smartphone*|pixel phone|openai|chatgpt|artificial intelligence|laptop*|windows 11|smart home*|app store|homekit|homepod|siri|vision pro|galaxy s*|gpu*|nvidia|ai models|llm|llms|generative ai|technology|tech|social media|privacy|cybersecurity|apple silicon|homebridge', 'apple|google|microsoft|ai|app|apps|device*|software|mac|phone*|hardware|digital|internet|security|podcast'],
    ['Cars & Motorcycles', 'car|cars|motorcycle*|electric vehicle*|ev|evs|suv|suvs|horsepower|bmw|porsche|ferrari|tesla|sedan|toyota|mustang|turbo*|v8|mercedes|supercar*|race car*|motorsport*|automotive|chassis|harley*|cafe racer|drivetrain|corvette|ducati|yamaha', 'drive|driving|engine|vehicle*|ford|honda|racing|garage|truck*|road|wheel*|driver*|audi'],
    ['Health & Fitness', 'workout*|fitness|yoga|meditation|mental health|therapy|therapist*|nutrition|weight loss|running shoes|strength training|wellness|mindfulness|anxiety|diabetes|gym|exercise*|sleep better|running training', 'health|healthy|body|doctor*|sleep|diet|stress|running|run|walk|disease*|medical|protein'],
    ['Art & Design', 'illustration*|illustrator*|typography|typeface*|typewriter*|graphic design|artist*|artwork*|painting|paintings|sculpture*|sketchbook*|architecture|architect|architects|gallery|zine|zines|industrial design|watercolor*|watercolour*|collage*|printmaking|calligraphy|cartoonist*|posters|exhibition*|pavilion', 'art|design|designer*|creative|creativity|drawing*|museum*|studio|poster|ink|house|building|visual|facade|fonts|font'],
    ['Comics & Humor', 'comic|comics|webcomic*|meme|memes|cartoon|cartoons|funny|humor|humour|satire|hilarious|graphic novel*|parody|joke|jokes', 'laugh*|strip|silly|lol|fail|fails|cat pictures'],
    ['Blogging & the Web', 'indieweb|indie web|blogging|blogroll*|weeknote*|webmention*|small web|personal website*|personal site*|rss|fediverse|mastodon|activitypub|blogger*|blogosphere|open web|pkm|obsidian|digital garden*|microblog*|micro.blog|bear blog|blog post*', 'blog|blogs|website|notes|links|web|newsletter*|domain|bluesky'],
    ['Family & Parenting', 'parenting|toddler*|pregnan*|motherhood|fatherhood|homeschool*|newborn*|breastfeeding|baby|babies|parents|kids activities', 'kids|children|mom|mum|dad|family|school|son|daughter'],
    ['Faith', 'bible|jesus|gospel|church|theology|scripture|sermon*|catholic|christian*|prayer*|buddhis*|islam*|judaism|torah|psalm*|devotional*', 'faith|god|spiritual*|worship|pastor*|soul'],
  ];
  const reOf = words => new RegExp('(^|[^\\p{L}\\p{N}])(' + words.split('|').sort((a, b) => b.length - a.length)
    .map(w => w.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*$/, '\\p{L}*').replace(/ /g, '[\\s-]+')).join('|') + ')(?=$|[^\\p{L}\\p{N}])', 'giu');
  let built = null; // made the first time it's needed: opening the app shouldn't pay for it
  const rx = () => (built ||= TOPICS.map(([name, s, w]) => ({ name, strong: reOf(s), weak: reOf(w) })));
  const hits = (re, text) => [...new Set([...text.matchAll(re)].map(x => x[2].toLowerCase().replace(/\s+/g, ' ')))];
  const GENERIC_NEWS = /\b(news|times|post|tribune|gazette|herald|wire|telegraph|daily|courier|chronicle|observer|guardian|reuters|bbc|cnn|npr)\b/i;

  // What one post is about: points for each topic, at most 3 a post so one long post can't decide for a feed
  function scorePost(p) {
    const title = p.title || '', text = (p.summary || '').slice(0, 400), tags = (p.tags || '').split('\t').filter(Boolean).join(' ; ');
    const out = [];
    for (const t of rx()) {
      const sg = tags ? hits(t.strong, tags) : [], wg = tags ? hits(t.weak, tags) : [];
      const st = hits(t.strong, title), wt = hits(t.weak, title), sx = hits(t.strong, text), wx = hits(t.weak, text);
      const n = sg.length * 2.5 + wg.length * 1.2 + st.length * 1.6 + wt.length * 0.5 + sx.length * 0.9 + Math.min(1, wx.length * 0.25);
      if (n) out.push({ name: t.name, n: Math.min(3, n), tags: [...sg, ...wg], words: [...st, ...sx] });
    }
    return out;
  }

  // feed: { title, news } (news: it's a publication, not a person); posts: its newest stories {title, summary, tags}
  // → { topic, tags, words } or { topic: '', why: 'few' | 'mixed' }
  function topicOf(feed, posts) {
    // a comic or show that puts its own name in every title isn't about the words in its name
    const self = (feed.title || '').trim(), strip = t => self.length > 3 ? (t || '').split(self).join(' ') : (t || '');
    posts = posts.slice(0, 20).map(p => ({ title: strip(p.title), summary: strip(p.summary), tags: p.tags }));
    const sum = new Map(), add = (name, n) => { const s = sum.get(name) || { n: 0, posts: 0, hits: 0, tags: {}, words: {} }; sum.set(name, s); s.n += n; return s; };
    for (const p of posts) for (const h of scorePost(p)) {
      const s = add(h.name, h.n); if (h.n >= 0.9) s.posts++; if (h.n >= 0.5) s.hits++;
      for (const w of h.tags) s.tags[w] = (s.tags[w] || 0) + 1;
      for (const w of h.words) s.words[w] = (s.words[w] || 0) + 1;
    }
    // the feed's own name counts like a few posts, when some of its posts agree with it
    const own = new Set();
    for (const h of scorePost({ title: self })) {
      const s = sum.get(h.name); if (!s || (posts.length > 2 && s.hits < 2)) continue;
      add(h.name, Math.max(2.5, posts.length * (h.n >= 1.6 ? 0.45 : 0.3))); if (h.n >= 1.6) own.add(h.name);
    }
    const top = [...sum].sort((a, b) => b[1].n - a[1].n), n = Math.max(posts.length, 1);
    const best = (o, k) => { // the commonest few, without "camera" beside "film camera" or "recipe" beside "recipes"
      const l = [];
      for (const [w] of Object.entries(o).sort((a, b) => b[1] - a[1] || b[0].length - a[0].length)) if (!l.some(x => x.includes(w) || w.includes(x))) l.push(w);
      return l.slice(0, k);
    };
    if (top.length) {
      const [name, s] = top[0], second = top[1] ? top[1][1].n : 0;
      const enough = own.has(name) ? s.n / n >= 0.6 : s.posts >= 3 && s.posts / n >= 0.3 && s.n / n >= 0.65;
      // near: everything it's about to some degree; sure: enough to say it's in the wrong folder (tidy, below)
      const near = top.filter(x => x[1].n >= s.n * 0.35).map(x => x[0]);
      if (enough && s.n >= second * 1.25) return { topic: name, tags: best(s.tags, 3), words: best(s.words, 3), byName: own.has(name), near, sure: posts.length >= 4 && s.n / n >= 0.8 && s.n >= second * 1.6 };
    }
    if (feed.news && GENERIC_NEWS.test(feed.title || '')) return { topic: 'News', tags: [], words: [], outlet: true };
    return { topic: '', why: posts.length < 3 ? 'few' : 'mixed' };
  }

  // Which topics a folder's own name covers: "Food & Gardens" takes Food & Cooking and Gardening
  function topicsOfFolder(name) {
    const low = (name || '').trim().toLowerCase();
    if (!low) return [];
    return rx().filter(t => t.name.toLowerCase() === low || hits(t.strong, name).length || t.name.toLowerCase().split(/ & | the /).some(part => part.length > 2 && new RegExp(`(^|[^\\p{L}])${part.replace(/s$/, '')}s?($|[^\\p{L}])`, 'iu').test(low))).map(t => t.name);
  }

  // ---- Tidy my folders: ideas for folders people made themselves
  // Folders for people, favourites or a kind of thing ("Friends", "Must read", "Blogs") aren't about a topic, so their feeds are where they belong
  const NOT_TOPICS = /^(my |the |all |other |some )*(close |old |good )?(friends?|family|people|folks|personal|favou?rites?|faves?|best|top|must[ -]?reads?|daily|today|weekly|first|important|priority|vip|work|local|news|headlines|newspapers?|blogs?|bloggers?|writers?|authors|magazines?|podcasts?|videos?|youtube|newsletters?|reading room|read(ing)? list|read later)\b/i;
  const CATCH_ALL = /^(my )?(misc\.?|miscellaneous|other|others|other stuff|stuff|random|random stuff|general|various|assorted|everything( else)?|the rest|rest|unsorted|uncategori[sz]ed|unfiled|to sort|sort me|grab bag|mixed|mixed bag|odds (and|&) ends|bits (and|&) (bobs|pieces)|new|new folder|new feeds|untitled( folder)?|feeds|my feeds|default|imported)$/i;
  function folderKind(name) {
    const n = (name || '').trim();
    if (CATCH_ALL.test(n)) return { kind: 'any', topics: [] };
    if (NOT_TOPICS.test(n)) return { kind: 'keep', topics: /^(the )?(news|headlines|newspapers?)$/i.test(n) ? ['News'] : [] };
    const topics = topicsOfFolder(n);
    return { kind: topics.length ? 'topic' : 'keep', topics };
  }
  const BIG = 12, GROUP = 3, SMALL = 3; // a folder worth splitting; feeds that make a folder; a folder small enough to join another

  // folders: [{ id, name, parent, locked }] (locked: a followed list keeps it); feeds: [{ id, folder }]; about: feed id → topicOf()
  // → { ideas: [{ kind: split|join|move|clear, from, to, topic, drop, groups: [{ folder, name, parent, topic, feeds }], left }], fine: [folder ids] }
  // Each feed is in one idea at most, so any of them can be left out.
  function tidy(folders, feeds, about) {
    const info = new Map(folders.map(f => [f.id, { ...f, ...folderKind(f.name), feeds: feeds.filter(x => x.folder === f.id).map(x => x.id) }]));
    const all = [...info.values()], open = all.filter(f => !f.locked), kids = f => all.some(x => x.parent === f.id), ideas = [], used = new Set();
    const related = (a, b) => a.parent === b.id || b.parent === a.id;
    const taken = new Set(all.map(f => f.name.toLowerCase()));
    // Two folders for one thing: a small one goes into the bigger one
    const joins = new Map();
    for (const f of open.filter(f => f.kind === 'topic' && f.feeds.length && f.feeds.length <= SMALL && !kids(f)).sort((a, b) => a.feeds.length - b.feeds.length || b.id - a.id)) {
      const to = open.filter(t => t !== f && !joins.has(t.id) && ![...joins.values()].includes(f.id) && t.kind === 'topic' && !related(f, t) && t.feeds.length >= f.feeds.length && f.topics.every(x => t.topics.includes(x))
        // and what's in it has to agree, so "Vinyl" and "Music" stay apart when one isn't about music at all
        && f.feeds.some(id => about.get(id)?.near?.some(n => t.topics.includes(n)))).sort((a, b) => a.topics.length - b.topics.length || b.feeds.length - a.feeds.length)[0];
      if (!to) continue;
      joins.set(f.id, to.id); f.feeds.forEach(id => used.add(id));
      ideas.push({ kind: 'join', from: f.id, to: to.id, topic: f.topics[0], drop: f.id, groups: [{ folder: to.id, name: to.name, feeds: [...f.feeds] }], left: 0 });
    }
    const home = topic => { // the folder you have for a topic
      const t = open.filter(f => f.topics.includes(topic) && !joins.has(f.id)).sort((a, b) => a.topics.length - b.topics.length || b.feeds.length - a.feeds.length)[0];
      return t || null;
    };
    const news = (topic, n) => n >= GROUP && !taken.has(topic.toLowerCase());
    const byTopic = ids => { const m = new Map(); for (const id of ids) { const t = about.get(id)?.topic; if (t && !used.has(id)) m.set(t, [...(m.get(t) || []), id]); } return m; };
    const add = idea => { idea.groups.forEach(g => g.feeds.forEach(id => used.add(id))); ideas.push(idea); };

    for (const f of open) {
      if (joins.has(f.id) || !f.feeds.length) continue;
      if (f.kind === 'topic') { // feeds that look out of place in it
        const to = new Map(), covers = new Set([...f.topics, ...(info.get(f.parent)?.topics || [])]);
        for (const id of f.feeds) {
          const a = about.get(id); if (!a?.sure || a.near.some(n => covers.has(n))) continue;
          const h = home(a.topic); if (h && h !== f && h.id !== f.parent) to.set(h.id, [...(to.get(h.id) || []), id]);
        }
        for (const [t, ids] of to) add({ kind: 'move', from: f.id, to: t, topic: '', drop: null, groups: [{ folder: t, name: info.get(t).name, feeds: ids }], left: f.feeds.length - ids.length });
      }
      if (f.kind === 'any') { // Misc: what fits elsewhere, and new folders for what there's enough of
        const groups = [];
        for (const [topic, ids] of byTopic(f.feeds)) {
          const h = home(topic), same = groups.find(g => h && g.folder === h.id);
          if (same) same.feeds.push(...ids);
          else if (h) groups.push({ folder: h.id, name: h.name, topic, feeds: ids });
          else if (news(topic, ids.length)) groups.push({ folder: null, name: topic, parent: null, topic, feeds: ids });
        }
        const n = groups.reduce((m, g) => m + g.feeds.length, 0);
        if (n) add({ kind: 'clear', from: f.id, to: null, topic: '', drop: n === f.feeds.length && !kids(f) ? f.id : null, groups, left: f.feeds.length - n });
      }
      const rest = f.feeds.filter(id => !used.has(id));
      if (f.kind === 'topic' && !f.parent && rest.length >= BIG) { // too big: folders inside it for the groups that stand out
        const groups = [...byTopic(rest)].filter(([t, ids]) => !f.topics.includes(t) && !home(t) && news(t, ids.length) && ids.length < rest.length).map(([topic, feeds]) => ({ folder: null, name: topic, parent: f.id, topic, feeds }));
        if (groups.length) add({ kind: 'split', from: f.id, to: null, topic: '', drop: null, groups, total: f.feeds.length, left: rest.length - groups.reduce((m, g) => m + g.feeds.length, 0) });
      }
    }
    const order = ['split', 'join', 'clear', 'move'], touched = new Set(ideas.map(i => i.from));
    ideas.sort((a, b) => order.indexOf(a.kind) - order.indexOf(b.kind) || b.groups.reduce((m, g) => m + g.feeds.length, 0) - a.groups.reduce((m, g) => m + g.feeds.length, 0));
    ideas.forEach((x, i) => { x.key = `${x.kind}:${x.from}:${x.to || i}`; x.groups.sort((a, b) => b.feeds.length - a.feeds.length); });
    return { ideas, fine: all.filter(f => !touched.has(f.id) && f.feeds.length).map(f => f.id) };
  }

  const api = { tidy, folderKind, topicOf, topicsOfFolder, topics: TOPICS.map(t => t[0]) };
  if (typeof module !== 'undefined' && module.exports) module.exports = api; else window.FeedSort = api;
})();
