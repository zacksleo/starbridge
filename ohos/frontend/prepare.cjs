const fs = require('node:fs');
const path = require('node:path');
const output = path.resolve(__dirname, '../ui');
fs.mkdirSync(output, {recursive:true});
const raw = path.resolve(__dirname, '../hap/entry/src/main/resources/rawfile/terminal');
fs.mkdirSync(raw, {recursive:true});
function copy(from, name) {
  fs.copyFileSync(path.join(__dirname,from), path.join(output,name));
}
for (const file of ['app.js','i18n.js','style.css']) copy('../../client-ui/'+file,file);
for (const [from,name] of [
  ['xterm/lib/xterm.js','xterm.js'], ['xterm/css/xterm.css','xterm.css'],
  ['addon-fit/lib/addon-fit.js','addon-fit.js'], ['xterm/LICENSE','xterm.LICENSE.txt'],
  ['addon-fit/LICENSE','addon-fit.LICENSE.txt']
]) fs.copyFileSync(path.resolve(__dirname, 'node_modules/@xterm/', from),path.join(raw,name));
for(const file of ['terminal.html','terminal.js','terminal.css']) fs.copyFileSync(path.join(__dirname,file),path.join(raw,file));
for(const file of ['workspace.js','workspace.css']) copy(file,file);
const html=fs.readFileSync(path.resolve(__dirname,'../../client-ui/index.html'),'utf8');
fs.writeFileSync(path.join(output,'index.html'),html.replace('  <script src="/app.js"',`  <link rel="stylesheet" href="/workspace.css">
  <script src="/workspace.js" defer></script>
  <script src="/app.js"`));
