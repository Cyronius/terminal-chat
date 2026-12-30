// Serves site/dist on this computer only, with gzip as GitHub Pages does, 2026-12-28.
import http from 'node:http'; import fs from 'node:fs'; import path from 'node:path'; import zlib from 'node:zlib'
const root = path.resolve(process.argv[2]), port = +process.argv[3]
const T = {'.html':'text/html; charset=utf-8','.js':'text/javascript','.css':'text/css','.wasm':'application/wasm','.wgsl':'text/plain'}
http.createServer((q,s)=>{ let p=path.resolve(root,'.'+decodeURIComponent(new URL(q.url,'http://x').pathname)); if(!p.startsWith(root)){s.writeHead(403);return s.end()}
 if(fs.existsSync(p)&&fs.statSync(p).isDirectory())p=path.join(p,'index.html'); if(!fs.existsSync(p)){s.writeHead(404);return s.end('404')}
 const z=zlib.gzipSync(fs.readFileSync(p),{level:9}); s.writeHead(200,{'content-type':T[path.extname(p)]||'application/octet-stream','content-encoding':'gzip','content-length':z.length,'cache-control':'no-store'}); s.end(z)
}).listen(port,'127.0.0.1',()=>console.log('pid',process.pid))
