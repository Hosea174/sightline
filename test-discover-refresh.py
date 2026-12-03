"""Exercise catalog refresh with fixed feeds, including overlap and failure."""
import json, os, subprocess, sys, tempfile, unittest
from pathlib import Path

SCRIPT=Path(__file__).resolve().parent/'scripts'/'refresh-discover.py'
CHILD=r'''
import io, json, os, runpy, sys, urllib.error, urllib.request
feed="""<rss><channel><item><title>New</title><link>https://www.lapa.ninja/post/new/</link><pubDate>Thu, 12 Nov 2026 16:45:47 +0000</pubDate><description>&lt;img src="https://images.test/new.png"&gt;</description></item></channel></rss>"""
listing="""<a href="https://example.test/?utm_source=x"><img src="https://images.test/a.png"><div class="text-inspiration">Example</div></a>"""
def award(slug, url):
 return f'<a aria-label="{slug}" class="figure-rollover__link" href="/sites/{slug}"><img data-srcset="https://images.test/award.png 1x"></a><a href="{url}" data-visit-count-identifier-value="{slug}">Visit</a><span class="budget-tag--sotd">SOTD</span><div><span>Nov 20, 2026</span></div>'
tiles=[
 {'slug':'shared','sourceUrl':'https://www.winner.test/#top'},
 {'slug':'new-pixl','sourceUrl':'https://pixl.test'},
 {'slug':'same-pixl','sourceUrl':'http://www.pixl.test/?utm_source=gallery'},
 {'slug':'social-post','sourceUrl':'https://x.com/example/status/123'},
]
def pixlpin_page(tiles, cursor):
 return json.dumps({'tiles':[{**tile,'image':{'src':'https://images.test/pixl.webp'}} for tile in tiles],
                    'nextCursor':cursor},separators=(',',':'))
pixlpin='<script>self.__next_f.push([1,'+json.dumps('{"initial":'+pixlpin_page(tiles,'page+2')+'}')+'])</script>'
class Response:
 def __init__(self,body): self.body=body.encode()
 def __enter__(self): return self
 def __exit__(self,*args): pass
 def read(self,n): return self.body

def fake(request,timeout=0):
 url=request.full_url
 if url=='https://gsap.com/showcase/':
  if os.environ.get('FAIL_FEED'):raise OSError('offline')
  return Response('<script src="/assets/js/runtime~main.test.js"></script><script src="/assets/js/main.test.js"></script>')
 if url.endswith('runtime~main.test.js'):return Response('42:"route",42:"hash",99:"datahash"')
 if url.endswith('/main.test.js'):return Response('Promise.all([n.e(42)]).then(n.bind(n,123)),"@site/src/pages/showcase.js"')
 if url.endswith('route.hash.js'):return Response('()=>s.e(99).then(s.t).then((e=>e.gspages.showcases))')
 if url.endswith('99.datahash.js'):
  sites=[{'title':'GSAP '+str(i),'item_url':{'full':u},'image':'https://images.test/g.png','tags':'React'} for i,u in enumerate(['http://www.winner.test/?utm_source=gsap#top','https://gsap-new.test/','http://www.gsap-new.test/?ref=gallery','https://gsap.com/showcase-submission/'])]
  return Response('JSON.parse('+repr(json.dumps({'gspages':{'showcases':sites}}))+')')
 if 'index.xml' in url:
  raise AssertionError('Retired Lapa source requested')
 if 'unused-index.xml' in url:
  if os.environ.get('FAIL_FEED'):raise OSError('offline')
  return Response(feed)
 if 'lapa.ninja/post' in url:return Response('<a href="https://new.test/"><span>Visit Website</span></a>')
 if 'bookmarkify' in url:raise AssertionError('Retired Bookmarkify source requested')
 if 'sites_of_the_day' in url:
  if os.environ.get('FAIL_FEED'):raise OSError('offline')
  if 'page=2' in url:return Response(award('existing','https://example.test/'))
  return Response(award('winner','https://winner.test/?utm_source=awwwards')+'<a href="?page=2">Next</a>')
 if url in ('https://www.awwwards.com/sites/winner','https://www.awwwards.com/sites/existing'):
  return Response('<ul class="list-tags"><li><strong><a href="/websites/design-agencies/" class="button button--tag">Design Agencies</a></strong></li></ul>')
 if url=='https://thefwa.com/api/winners?per=50&page=1':
  if os.environ.get('FAIL_FEED'):raise OSError('offline')
  return Response(json.dumps({
   'items':[
    {'slug':'fwa-fresh','title':'FWA Fresh','project_url':'https://fwa-fresh.test/?ref=fwa&utm_source=thefwa','awarded_on':'2026-12-03','winner_type':'judged','images':['submissions/abc/1.webp'],'year_awards':[]},
    {'slug':'legacy-overlap','title':'Legacy Overlap','project_url':'https://legacy-overlap.test/','awarded_on':'2026-12-01','winner_type':'golden_ticket','images':['submissions/def/1.webp'],'year_awards':[]},
    {'slug':'ai-trailer','title':'AI Trailer','project_url':'https://youtu.be/abc123?si=xyz','awarded_on':'2026-11-30','winner_type':'legacy','images':['submissions/ghi/1.webp'],'year_awards':[]},
   ],
   'total':3,'page':1,'per':50,'pages':1,
  }))
 if 'pixlpin.com/designs/site' in url:return Response(pixlpin)
 if url=='https://pixlpin.com/api/designs?category=site&cursor=page%2B2':
  return Response(pixlpin_page([tiles[0], {'slug':'scroll-result','sourceUrl':'https://scroll.test'}], 'page-3'))
 if url=='https://pixlpin.com/api/designs?category=site&cursor=page-3':
  raise urllib.error.HTTPError(url,401,'Unauthorized',None,io.BytesIO(b'{"walled":true}'))
 if 'esirop.github.io' in url:
  raise urllib.error.HTTPError(url,304,'Not Modified',None,None)
 raise AssertionError(url)
urllib.request.urlopen=fake
sys.argv=[sys.argv[1],sys.argv[2]]
runpy.run_path(sys.argv[0],run_name='__main__')
'''
class RefreshTest(unittest.TestCase):
 def test_retired_sources_cannot_return_and_overlap_is_kept(self):
  import ast
  tree=ast.parse(SCRIPT.read_text(encoding='utf8'))
  scope={}
  exec(compile(ast.Module(body=[node for node in tree.body if isinstance(node,ast.FunctionDef) and node.name=='eligible_site'],type_ignores=[]),'policy','exec'),scope)
  eligible=scope['eligible_site']
  self.assertFalse(eligible({'sources':[{'name':'Lapa Ninja'},{'name':'Bookmarkify'}]}))
  self.assertFalse(eligible({'sources':[{'name':'Awwwards','awards':['Honorable Mention']}]}))
  self.assertTrue(eligible({'sources':[{'name':'Awwwards','awards':['Honorable Mention','Site of the Day']}]}))
  self.assertTrue(eligible({'sources':[{'name':'Awwwards','awards':['Honorable Mention']},{'name':'GSAP'}]}))
 def test_incremental_merge_and_independent_failure(self):
  with tempfile.TemporaryDirectory() as d:
   path=Path(d)/'sites.json'
   path.write_text(json.dumps([
    {'title':'Example','url':'https://example.test','image':'a','tags':[],
     'sources':[{'name':'Awwwards','url':'https://www.awwwards.com/sites/existing','date':'2026-11-19','awards':['Honorable Mention']}]},
    {'title':'Legacy Overlap','url':'https://legacy-overlap.test/','image':'b','tags':[],
     'sources':[{'name':'FWA','url':'https://legacy.thefwa.com/cases/legacy-overlap','date':'2026-11-01','awards':['FWA of the Day']}]},
   ]))
   def run(fail=False):
    env=os.environ.copy()
    if fail:env['FAIL_FEED']='1'
    process=subprocess.run([sys.executable,'-c',CHILD,str(SCRIPT),str(path)],capture_output=True,text=True,env=env,check=True)
    return json.loads(process.stdout)
   first=run();self.assertEqual((first['gsapAdded'],first['gsapMerged'],first['gsapErrors']),(1,1,0));self.assertEqual((first['added'],first['bookmarkMerged']),(0,0))
   self.assertEqual((first['fwaAdded'],first['fwaMerged'],first['fwaErrors']),(1,1,0))
   self.assertEqual((first['indexAdded'], first['indexErrors'], first['pixlpinAdded'], first['pixlpinMerged'], first['pixlpinErrors']), (1,0,2,2,0))
   self.assertEqual(first['indexMerged'], 1)
   second=run();self.assertEqual((second['gsapAdded'],second['gsapMerged'],second['gsapErrors']),(0,0,0));self.assertEqual((second['added'],second['bookmarkMerged']),(0,0))
   self.assertEqual((second['fwaAdded'],second['fwaMerged'],second['fwaErrors']),(0,0,0))
   self.assertEqual((second['indexAdded'],second['pixlpinAdded'],second['pixlpinMerged']),(0,0,0))
   failed=run(True);self.assertEqual(failed['gsapErrors'],1);self.assertEqual(failed['fwaErrors'],1);self.assertFalse(failed['lapaFeedError']);self.assertFalse(failed['bookmarkErrors'])
   self.assertEqual((failed['indexErrors'],failed['pixlpinErrors']),(1,0))
   records=json.loads(path.read_text(encoding='utf8'));self.assertEqual(len(records),7)
   self.assertEqual(sum(row['url']=='https://scroll.test' for row in records),1)
   self.assertFalse(any('youtu.be' in row['url'] for row in records))
   fwa_fresh=next(row for row in records if 'fwa-fresh.test' in row['url'])
   self.assertEqual(fwa_fresh['url'],'https://fwa-fresh.test/')
   overlap=next(row for row in records if 'legacy-overlap.test' in row['url'])
   self.assertEqual(len(overlap['sources']),1)
   self.assertEqual(overlap['sources'][0]['url'],'https://thefwa.com/w/legacy-overlap')
   self.assertEqual(overlap['sources'][0]['date'],'2026-12-01')
   self.assertEqual(overlap['sources'][0]['awards'],['FWA of the Day','Golden Ticket'])
   winner=next(row for row in records if 'winner.test' in row['url'])
   self.assertEqual(winner['url'],'https://winner.test/')
   self.assertIn('Design Agencies',winner['tags'])
   self.assertEqual([source['name'] for source in winner['sources']],['Awwwards','Pixlpin','GSAP'])
   self.assertEqual(winner['sources'][0]['date'],'2026-11-20')
   existing=next(row for row in records if 'example.test' in row['url'])
   self.assertEqual(existing['sources'][0]['awards'],['Honorable Mention','Site of the Day'])
   self.assertEqual(existing['sources'][0]['date'],'2026-11-20')
   retired_key=json.dumps(['gsap-new.test','/',[]],separators=(',',':'))
   path.with_name('discover-bundled-keys.json').write_text(json.dumps({'known':[retired_key],'current':[]}))
   after_retirement=run()
   self.assertEqual(after_retirement['gsapAdded'],0)
   self.assertFalse(any('gsap-new.test' in row['url'] for row in json.loads(path.read_text(encoding='utf8'))))

if __name__=='__main__':unittest.main()
