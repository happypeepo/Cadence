// Build a versioned manifest from the actual static Next export, including hashed chunks.
import {readdirSync,readFileSync,writeFileSync} from 'node:fs'
import {createHash} from 'node:crypto'
const files=readdirSync('out',{recursive:true,withFileTypes:true}).filter(f=>f.isFile()).map(f=>f.parentPath+'/'+f.name)
const hash=createHash('sha256')
const urls=[]
for(const file of files.sort()){
 if(file.includes('/ort/')||file.includes('/runtime/')||file.endsWith('.map')||file.endsWith('sw.js'))continue
 hash.update(readFileSync(file))
 urls.push(file.slice(3).replace(/index\.html$/,''))
}
writeFileSync('out/sw.js',"const shell='cadence-shell-"+hash.digest('hex').slice(0,16)+"', urls="+JSON.stringify(urls)+";\n"+readFileSync('scripts/service-worker.js','utf8'))
