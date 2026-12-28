# Traces: ASK-SITE, ASK-DEMO
# Checks the page in one browser: check.py chrome|msedge|firefox [address], 2026-12-28.
import glob, os, sys, time
from playwright.sync_api import sync_playwright
name=sys.argv[1]; AT=sys.argv[2] if len(sys.argv)>2 else 'http://127.0.0.1:18431/'; SHOTS=os.environ.get('SHOTS'); bad=[]; n=0
def ok(what,x):
    global n; n+=1
    if not x: bad.append(what)
def page(b,**k):
    pg=b.new_page(**k); pg.errors=[]
    pg.on('console',lambda m:pg.errors.append(m.text) if m.type=='error' else None); pg.on('pageerror',lambda e:pg.errors.append(str(e)))
    pg.on('request',lambda r:pg.errors.append('foreign '+r.url) if not r.url.startswith((AT,'data:')) else None)
    pg.goto(AT); pg.locator('#surface').scroll_into_view_if_needed(); pg.wait_for_selector('#story',state='detached',timeout=15000); return pg
known=lambda pg:pg.locator('#known').text_content()
btn=lambda pg:pg.locator('#surface button').last
def wait(pg,f):
    t=time.time()
    while time.time()-t<8:
        if f(): return True
        pg.wait_for_timeout(40)
    return False
def press(pg):
    b=btn(pg).bounding_box(); pg.mouse.click(b['x']+b['width']/2,b['y']+b['height']/2)
with sync_playwright() as p:
    ff=glob.glob(os.environ.get('LOCALAPPDATA','')+'/ms-playwright/firefox-*/firefox/firefox.exe')
    b=p.firefox.launch(headless=True,executable_path=ff[0]) if name=='firefox' else p.chromium.launch(channel=name,headless=True)
    # Only the button
    pg=page(b,viewport=dict(width=1360,height=900)); labels=[]
    for i in range(60):
        l=btn(pg).get_attribute('aria-label')
        if l=='Start again': break
        if l=='Show all' and i%3: pg.wait_for_timeout(100)
        labels.append(l); press(pg); pg.wait_for_timeout(60)
        if l.startswith('Next'): ok('empty after next',known(pg)=='')
    ok('button stories '+str(labels[-3:]),l=='Start again' and labels.count('Next: full disk')==1 and 'main -> main' in known(pg))
    if SHOTS: pg.screenshot(path=SHOTS+'/'+name+'-s1.png')
    # Only keys
    pg=page(b,viewport=dict(width=1360,height=900)); i=pg.locator('#surface input'); i.click()
    hint=lambda:pg.locator('#surface input').get_attribute('placeholder')
    ok('hint',hint().startswith('type a command'))
    def line(t): pg.keyboard.type(t); pg.keyboard.press('Enter')
    line('python report.py'); line('a why')
    ok('offer',wait(pg,lambda:hint().startswith('find / -name')))
    if SHOTS: pg.screenshot(path=SHOTS+'/'+name+'-s2.png')
    pg.keyboard.press('Tab'); ok('tab',i.input_value()=='find / -name sales.csv 2>/dev/null'); pg.keyboard.press('Enter')
    ok('found',wait(pg,lambda:'data/sales.csv' in known(pg)))
    pg.keyboard.press('ArrowUp'); ok('up',i.input_value().startswith('find')); pg.keyboard.press('ArrowUp'); ok('up2',i.input_value()=='a why'); pg.keyboard.press('ArrowDown'); pg.keyboard.press('ArrowDown'); ok('down',i.input_value()=='')
    pg.keyboard.type('abc'); pg.keyboard.press('Control+c'); ok('ctrl c',i.input_value()=='')
    for _ in range(4): line('ls -la')
    a=pg.locator('#surface').screenshot(); y=pg.evaluate('scrollY'); bb=pg.locator('#surface').bounding_box(); pg.mouse.move(bb['x']+200,bb['y']+200); pg.mouse.wheel(0,-240); pg.wait_for_timeout(250)
    ok('wheel moves terminal',pg.locator('#surface').screenshot()!=a and pg.evaluate('scrollY')==y)
    pg.mouse.wheel(0,2400); pg.wait_for_timeout(100); pg.keyboard.press('Control+l'); ok('ctrl l',wait(pg,lambda:known(pg)==''))
    pg.keyboard.press('Tab'); ok('tab leaves',pg.evaluate("document.activeElement.tagName")=='BUTTON')
    i.click(); line("echo '<img src=x onerror=alert(1)> é日本 😀' | cat"); ok('text is text',wait(pg,lambda:'<img src=x' in known(pg)) and pg.locator('#known img').count()==0)
    line('x'*3000); line('cat /nope | | ; "'); line('a '+'why '*300); ok('alive',pg.locator('#surface input').count()==1 and pg.errors==[])
    # Phone
    k=dict(viewport=dict(width=360,height=740)); 
    if name!='firefox': k.update(has_touch=True,is_mobile=True,device_scale_factor=2)
    m=page(b,**k); ok('no sideways scroll',m.evaluate('document.documentElement.scrollWidth')<=360)
    for _ in range(8): press(m); m.wait_for_timeout(80)
    ok('phone button','find /' in known(m))
    if SHOTS: m.locator('.demo').screenshot(path=SHOTS+'/'+name+'-s3.png')
    # Reduced motion: all of the answer at once
    r=page(b,reduced_motion='reduce'); r.locator('#surface input').click(); r.keyboard.type('python report.py'); r.keyboard.press('Enter'); r.keyboard.type('a why'); r.keyboard.press('Enter'); ok('reduced',btn(r).get_attribute('aria-label')=='Put it on the prompt')
    # No JavaScript, and no WebAssembly
    c=b.new_context(java_script_enabled=False); q=c.new_page(); q.goto(AT); ok('no js',q.locator('#story').is_visible() and q.locator('.get').is_visible())
    w=b.new_page(); w.add_init_script('delete window.WebAssembly'); w.goto(AT); w.locator('#surface').scroll_into_view_if_needed(); ok('no wasm',wait(w,lambda:w.locator('#error').is_visible()) and w.locator('#story').is_visible())
    for x in (pg,m,r): ok('errors '+str(x.errors)[:300],x.errors==[])
    b.close()
print(name,n-len(bad),'of',n,bad)
sys.exit(len(bad)>0)
