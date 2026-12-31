// 仅用于验收。离线运行两种排版器，不调用 TeX 编译器，不加载正文中的脚本或宏包。
const {createHash} = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const root = path.resolve(__dirname,'../output');
const katex = require(path.join(root,'tex-engines/node_modules/katex'));
const mathjax = require(path.join(root,'tex-engines/node_modules/mathjax/node-main.cjs'));

// 按完整输入和版本摘要复用结果。
function hash(s) {
    return createHash('sha256').update(s).digest('hex');
}
// 保留排版后的结构，仅从摘要中排除重复记录的输入注释。
function ka(formula,displayMode) {
    try {
        const out = katex.renderToString(formula,{displayMode,strict:'ignore',throwOnError:true,trust:false,maxExpand:1000});
        return {hash:hash(out.replace(/<annotation encoding="application\/x-tex">[\s\S]*?<\/annotation>/g,''))};
    } catch (error) {
        return {error:String(error.message).split(' at position')[0].slice(0,160)};
    }
}
// 每次清除编号，未知命令和排版错误必须记录为失败。
async function mj(engine,formula,display) {
    try {
        engine.texReset();
        const out=engine.startup.adaptor.outerHTML(await engine.tex2chtmlPromise(formula,{display}));
        if (/mjx-merror|data-mjx-error=|color: red;/.test(out)) {
            return {error:(out.match(/data-mjx-error="([^"]*)"/)?.[1]||'render error').slice(0,160)};
        }
        return {hash:hash(out.replace(/ data-latex="[^"]*"/g,''))};
    } catch (error) {
        return {error:String(error.message).slice(0,160)};
    }
}
// 以已验证完全相同的两侧实际 HTML 数学载体为输入，输出每个公式的定位证据。
async function main() {
    const shard=Number(process.argv[2]||0), total=Number(process.argv[3]||1);
    const engine=await mathjax.init({loader:{load:['input/tex','output/chtml','ui/safe']},
        tex:{packages:{'[-]':['require','noundefined']},processEnvironments:false,processRefs:false},
        options:{safeOptions:{allow:{URLs:'none',classes:'none',cssIDs:'none',styles:'none'}}}});
    console.log(engine.version,katex.version);
    if(engine.version!=='4.1.2' || katex.version!=='0.16.47')throw new Error('排版器版本变化');
    const seen=new Map();
    let count=0;
    const code=hash(fs.readFileSync(__filename));
    for(const group of ['tex-blind','tex-hard','tex-dev']){
        const base=path.join(root,group);
        const validation=JSON.parse(fs.readFileSync(path.join(base,'chain.json'),'utf8'));
        if(validation.differences.length!==0)throw new Error('产品差分尚未通过 '+group);
        for(const [i,record]of validation.records.entries()){
            if(i%total!==shard)continue;
            const folder=path.join(base,'products',record.key);
            const input=fs.readFileSync(path.join(folder,'formulas.json'));
            const dest=path.join(folder,'engines.json');
            const checksum=hash(input);
            if(fs.existsSync(dest)){
                const previous=JSON.parse(fs.readFileSync(dest,'utf8'));
                if(previous.input===checksum&&previous.script===code&&previous.html===record.formats.html.sha256)continue;
            }
            const entries=[];
            for(const [display,source,visible] of JSON.parse(input)){
                const key=hash(JSON.stringify([display,source,visible]));
                if(!seen.has(key)){
                    seen.set(key,{key,katex:ka(source,display),mathjax:await mj(engine,visible,display)});
                }
                entries.push(seen.get(key));
            }
            const report={input:checksum,script:code,html:record.formats.html.sha256,entries};
            fs.writeFileSync(dest+'.new',JSON.stringify(report));
            fs.renameSync(dest+'.new',dest);
            count+=entries.length;
            if(seen.size>30000)seen.clear();
            if(i%(total*10)===shard)console.log(group,record.key,i,count);
        }
    }
    console.log("completed",shard,count);
}
main().catch(error=>{console.error(error);process.exitCode=1});
