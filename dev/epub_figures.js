// 在隔离的阅读器页面内分别载入同一正文的旧版样式和已核实的增量。
async page => {
  const origin = new URL(page.url()).origin;
  // 图像只能读取本次核验从归档中提取的本地文件。
  await page.route('**/*', route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
  // 按批读入持久化的正文和图片。复用单个阅读框，避免下一份受上一份的版面影响。
  return await page.evaluate(async () => {
    const {screens, delta, books} = await (await fetch('/index.json')).json();
    const {part, scale} = Object.fromEntries(new URL(location.href).searchParams);
    const batch = Object.entries(books).slice(52 * Number(part), 52 * (Number(part) + 1));
    const frame = document.querySelector('iframe');
    const rows = {sources:Object.fromEntries(batch), docs:batch.length, calls:0, loaded:0, independent:0,
                  clippedBefore:0, clippedAfter:0, changed:[], issues:[]};
    for (const [key, [total, count]] of batch) {
      // 每份电子书都在同源、无活动脚本的正文页中解码实际归档里的图片。
      await new Promise((loaded, failed) => {
        frame.onload = loaded;
        frame.onerror = failed;
        frame.src = '/' + key + '/EPUB/text/content.xhtml';
      });
      const doc = frame.contentDocument;
      const images = Array.from(doc.images);
      for (const image of images) await image.decode();
      await doc.fonts.ready;
      const style = doc.createElementNS('http://www.w3.org/1999/xhtml', 'style');
      doc.head.appendChild(style);
      const standalone = new Set(doc.querySelectorAll('.docvortex-visual-body--image > img'));
      if (images.length !== total || standalone.size !== count) throw Error(key);
      rows.loaded += total;
      rows.independent += count;
      for (const [width,height] of screens) {
        frame.width = String(width);
        frame.height = String(height);
        // 浏览器可能把长图拆为多个栏内碎片，也可能只生成一个越界的图像框。
        function measure(extra) {
          style.textContent = 'html{font-size:' + scale + '%;width:100vw;height:100vh;column-gap:0;column-fill:auto;column-width:100vw;margin:0;padding:0;}' + extra;
          const result = [];
          for (const img of images) {
            const fragments = Array.from(img.getClientRects());
            // 按图所在栏的起点计算右边界，逐片检查超出栏高、栏宽的问题。
            const overflow = fragments.length !== 1 || fragments.some(rect => {
              const column = Math.floor((rect.x + 0.1) / width);
              return rect.bottom > height + 1 || rect.top < -1 || rect.right > (column + 1) * width + 1;
            });
            result.push([img.width, img.height, overflow]);
          }
          return result;
        }
        const old = measure(''), current = measure(delta);
        for (let i = 0; i < images.length; i++) {
          const image = images[i], figure = standalone.has(image);
          const [w,h,cut] = old[i], [u,v,clipped] = current[i];
          rows.calls++;
          if (figure && cut) rows.clippedBefore++;
          if (figure && clipped) rows.clippedAfter++;
          const resized = w !== u || h !== v;
          if (resized || cut !== clipped) rows.changed.push([key,width,height,i,old[i],current[i]]);
          const distortion = Math.abs(u * image.naturalHeight - v * image.naturalWidth);
          const limit = height - 2 * parseFloat(doc.defaultView.getComputedStyle(image).fontSize);
          if ((clipped && !cut) || (resized && (!figure || h < limit - 1 ||
              u > w + 1 || v > h + 1 || !u || !v || distortion > Math.max(image.naturalHeight, image.naturalWidth) * 1.01))) {
            rows.issues.push([key,width,height,i,old[i],current[i]]);
          }
        }
      }
    }
    return rows;
  });
}
