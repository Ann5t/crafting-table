'use strict';

const { createInterface } = require('node:readline');
const { chromium } = require(process.argv[2]);

const interactive = 'a[href],button,summary,input:not([type=hidden]),textarea,select,[role=button],[role=link],[contenteditable=true]';
let browser;
let page;
let controls = [];
let revision = 0;
let observedUrl = '';
let allowedOrigins = [];
let pointer;

function webUrl(value) {
    const url = new URL(value);
    if (!['http:', 'https:'].includes(url.protocol) || url.username || url.password) {
        throw new Error('只接受 HTTP 或 HTTPS 网页。');
    }
    return url.href;
}

function allowedUrl(value, origins = allowedOrigins) {
    const url = webUrl(value);
    if (!origins.includes(new URL(url).origin)) throw new Error('网页超出本轮授权地址。');
    return url;
}

async function openBrowser(origins) {
    if (browser) return;
    allowedOrigins = origins;
    browser = await chromium.launch({ channel: 'msedge', chromiumSandbox: true, headless: true });
    const context = await browser.newContext({ acceptDownloads: true, serviceWorkers: 'block' });
    await context.route('**/*', route => {
        try {
            const url = new URL(webUrl(route.request().url()));
            if (route.request().isNavigationRequest() && !origins.includes(url.origin)) {
                return route.abort();
            }
        } catch {
            return route.abort();
        }
        return route.continue();
    });
    page = await context.newPage();
    page.setDefaultTimeout(6500);
    page.on('popup', popup => popup.close().catch(() => {}));
    page.on('dialog', dialog => dialog.dismiss());
}

async function observe() {
    const url = allowedUrl(page.url());
    const items = await page.locator(interactive).evaluateAll(elements => {
        const visible = [];
        for (let index = 0; index < elements.length && visible.length < 100; index++) {
            const element = elements[index];
            const rect = element.getBoundingClientRect();
            if (!rect.width || !rect.height || getComputedStyle(element).visibility !== 'visible') continue;
            const kind = element.tagName.toLowerCase();
            const type = element.getAttribute('type') || '';
            const label = (element.getAttribute('aria-label') || element.getAttribute('title') ||
                element.getAttribute('placeholder') || element.innerText || '')
                .trim().replace(/\s+/g, ' ').slice(0, 160);
            const href = element.getAttribute('href') || '';
            visible.push({ index, kind, type, label, href: href.slice(0, 320) });
        }
        return visible;
    });
    const title = (await page.title()).slice(0, 200);
    const text = (await page.locator('body').innerText()).slice(0, 12000);
    if (allowedUrl(page.url()) !== url) throw new Error('页面已变化，请先读取当前页面。');
    controls = items;
    observedUrl = url;
    revision++;
    return {
        url, title, text, revision,
        controls: items.map(({ index, ...visible }, offset) => ({ ref: offset + 1, ...visible })),
    };
}

async function control(request) {
    if (request.revision !== revision || page.url() !== observedUrl) {
        throw new Error('页面已变化，请先读取当前页面。');
    }
    if (!Number.isInteger(request.ref) || request.ref < 1 || request.ref > controls.length) {
        throw new Error('请选择当前页面中可见的控件。');
    }
    const observed = controls[request.ref - 1];
    const element = page.locator(interactive).nth(observed.index);
    const unchanged = await element.evaluate((node, expected) => {
        const label = (node.getAttribute('aria-label') || node.getAttribute('title') ||
            node.getAttribute('placeholder') || node.innerText || '')
            .trim().replace(/\s+/g, ' ').slice(0, 160);
        return node.tagName.toLowerCase() === expected.kind &&
            (node.getAttribute('type') || '') === expected.type &&
            (node.getAttribute('href') || '').slice(0, 320) === expected.href && label === expected.label;
    }, observed);
    if (!unchanged || !await element.isVisible()) throw new Error('控件已变化，请重新读取页面。');
    return element;
}

function pointerPosition(x, y) {
    const { width, height } = page.viewportSize();
    const normalize = (value, span) => Math.max(0, Math.min(999, Math.round(value / span * 999)));
    return { x: normalize(x, width), y: normalize(y, height) };
}

async function pointAt(element) {
    await element.scrollIntoViewIfNeeded();
    const box = await element.boundingBox();
    if (box) pointer = pointerPosition(box.x + box.width / 2, box.y + box.height / 2);
}

async function perform(request) {
    if (request.action === 'open') {
        if (!Array.isArray(request.origins)) throw new Error('网页超出本轮授权地址。');
        const url = allowedUrl(request.url, request.origins);
        await openBrowser(request.origins);
        await page.goto(url, { waitUntil: 'domcontentloaded', timeout: 15000 });
        return observe();
    }
    if (!page) throw new Error('请先在本轮浏览器里打开一个网页。');
    const url = allowedUrl(page.url());
    if (request.action === 'read') return observe();
    if (request.action === 'screenshot' || request.action === 'frame') {
        const watching = request.action === 'frame';
        const picture = await page.screenshot({
            type: 'jpeg', quality: watching ? 44 : 72, timeout: watching ? 1200 : 6000,
        });
        if (allowedUrl(page.url()) !== url) throw new Error('页面已变化，请先读取当前页面。');
        if (watching) {
            return {
                title: (await page.title()).slice(0, 160), name: '后台浏览器',
                image: { data: picture.toString('base64') }, pointer,
            };
        }
        return { name: '浏览器页面', url, image: { data: picture.toString('base64') } };
    }
    if (request.action === 'scroll') {
        if (!Number.isInteger(request.delta) || Math.abs(request.delta) > 1600)
            throw new Error('滚动距离需在 1600 像素内。');
        if (!pointer) {
            const { width, height } = page.viewportSize();
            await page.mouse.move(width / 2, height / 2);
            pointer = pointerPosition(width / 2, height / 2);
        }
        await page.mouse.wheel(0, request.delta);
        return observe();
    }

    const element = await control(request);
    if (request.action === 'click') {
        await pointAt(element);
        await element.click();
    } else if (request.action === 'fill') {
        const text = request.text;
        if (typeof text !== 'string' || text.length > 4000) throw new Error('输入文本过长。');
        const secret = await element.evaluate(node =>
            node.type === 'password' || /password|one-time-code|cc-number|cc-csc/i
                .test(node.getAttribute('autocomplete') || ''));
        if (secret) throw new Error('网页登录和敏感字段需在用户自己的浏览器中操作。');
        await element.fill(text);
        await pointAt(element);
    } else if (request.action === 'download') {
        await element.click({ trial: true });
        await pointAt(element);
        const [download] = await Promise.all([
            page.waitForEvent('download', { timeout: 10000 }),
            element.click(),
        ]);
        allowedUrl(download.url());
        const downloaded = await download.path();
        const stat = require('node:fs').statSync(downloaded);
        if (stat.size > 12 * 1024 * 1024) throw new Error('单份网页下载最多 12 MiB。');
        await download.saveAs(request.output);
        return { name: download.suggestedFilename(), bytes: stat.size, url: page.url() };
    } else {
        throw new Error('浏览器动作无效。');
    }
    return observe();
}

(async () => {
    const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
    try {
        for await (const line of input) {
            try {
                const result = await perform(JSON.parse(line));
                process.stdout.write(JSON.stringify(result) + '\n');
            } catch (error) {
                // Playwright exceptions can contain locators and page data.
                const message = error instanceof Error ? error.message.split('\n', 1)[0] : '网页操作失败。';
                process.stdout.write(JSON.stringify({ error: message.slice(0, 350) }) + '\n');
            }
        }
    } finally {
        if (browser) await browser.close();
    }
})();
