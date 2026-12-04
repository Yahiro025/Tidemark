import fs from 'node:fs';
import {execFileSync} from 'node:child_process';
const s=fs.readFileSync('../../tidemark-native/assets/marks/chatgpt.svg','utf8');
fs.writeFileSync('public/codex-mark.svg',s.replace('fill="currentColor"','fill="white"'));
const crops={
 'overview-row':['overview',12,60,462,72],
 'codex-row':['codex',12,60,462,72],
 'codex-detail':['codex',24,132,370,94],
 'overview-detail':['overview',24,132,370,94],
 'codex-windows':['codex',24,132,370,61],
 'clock-windows':['clock',24,132,370,61],
 'codex-reset':['codex',30,191,110,28],
 'clock-reset':['clock',30,191,110,28],
 'models-closed':['groups-closed',24,132,438,74],
 'models-open':['groups',24,132,438,140],
 'stale-detail':['stale',24,132,370,123],
 'fresh-detail':['fresh',24,132,370,89],
 'refresh-button':['stale',390,260,73,28],
 'urgent-cell':['urgent-open',28,60,62,72],
};
for(const [name,[source,x,y,w,h]] of Object.entries(crops)){
 execFileSync('ffmpeg',['-v','error','-y','-i',`public/textures/${source}.png`,'-vf',`crop=${w*4}:${h*4}:${x*4}:${y*4}`,'-frames:v','1',`public/textures/${name}.png`]);
}
