// From an empty database to the first machine and backup, in a real browser and with the real programs:
// npm run build && cargo build --release && node tests/browser/run.cjs
const assert = require('node:assert/strict');
const fs = require('node:fs');
const { randomBytes } = require('node:crypto');
const { chromium } = require('playwright');

const {
    codeOf,
    COPY,
    folder,
    newMachine,
    PANEL_BIN,
    RESTIC,
    run,
    startPanel,
    startVault,
    stop,
} = require('./bench.cjs');

const PASSWORD = 'correct horse battery staple';
const PIECE = 32 * 1024 ** 2;

let page;

const step = async (name, work) => {
    await work();
    console.log(`ok   ${name}`);
};

async function main() {
    await startVault();
    const { url, code, options, proxy } = await startPanel();
    const browser = await chromium.launch();
    page = await (await browser.newContext({ viewport: { width: 1440, height: 1000 } })).newPage();
    page.setDefaultTimeout(15_000);
    const problems = [];
    page.on('console', (message) => message.type() === 'error' && problems.push(message.text()));
    page.on('pageerror', (error) => problems.push(error.message));
    const sees = (text) => page.getByText(text).first().waitFor();
    const button = (name) => page.getByRole('button', { name, exact: true });
    const field = (name) => page.getByLabel(name, { exact: true });
    let key;
    let recoveryCodes;

    await step('the first page leads to the set-up', async () => {
        await page.goto(url);
        await page.getByRole('link', { name: 'Set it up' }).click();
        await sees('Make the first user');
    });

    const signUp = async () => {
        await field('Name').fill('alex');
        await field('Password').fill(PASSWORD);
        await field('Password again').fill(PASSWORD);
        await page.getByRole('checkbox').check();
        await button('Continue').click();
    };

    await step('a wrong code from the log is refused', async () => {
        await field('Code').fill('wrong');
        await signUp();
        await sees('This is not the code');
    });

    await step('the administrator is made', async () => {
        await field('Code').fill(code);
        await signUp();
        await sees('Protect your account');
    });

    await step('nothing opens before two-factor is set up', async () => {
        await page.goto(`${url}/shelf`);
        await sees('Protect your account');
        key = await page.locator('code').innerText();
        await field('Code from your app').fill(codeOf(key));
        await button('Continue').click();
        await sees('Your recovery codes');
        recoveryCodes = await page.locator('main li').allInnerTexts();
        assert.equal(recoveryCodes.length, 8);
        await page.getByRole('link', { name: 'I have saved them' }).click();
        await sees('Your shelf is empty');
    });

    const machine = await newMachine('web-1', (home) => `[apps.site]\npaths = ["${home}/data"]\nexclude = []\n`);
    fs.mkdirSync(`${machine.home}/data`);
    fs.writeFileSync(`${machine.home}/data/index.html`, 'x'.repeat(100_000));

    await step('a machine is linked with the code it shows', async () => {
        const { found, ended } = await machine.start(/\b([B-Z2-9]{4}-?[B-Z2-9]{4})\b/, 'link', 'http://127.0.0.1:7801');
        await page.getByRole('link', { name: 'Link a machine' }).click();
        await field('Code').fill(found[1]);
        await button('Look for the machine').click();
        await sees('This machine is waiting');
        await field('Name of the machine').fill('web-1');
        await button('The fingerprint is the same').click();
        await button('Link web-1').click();
        await sees('web-1 is linked.');
        await ended;
    });

    await step('its first backup is on the shelf', async () => {
        await machine.run('init', 'site');
        await machine.run('now', 'site', '--label', 'before deploy');
        await machine.run('tick');
        await page.getByRole('link', { name: 'Shelf' }).click();
        await sees('One tape up to date');
        await page.getByRole('link', { name: /site/ }).last().click();
        await sees('before deploy');
        await sees(`${machine.home}/data`);
    });

    await step('a backup is kept, and the vault knows it', async () => {
        await page.getByRole('button', { name: /before deploy/ }).click();
        await button('Keep it').click();
        await sees('This backup stays');
        const [backup] = JSON.parse(await machine.run('list', 'site', '--json'));
        assert.equal(backup.keep, true);
    });

    await step('signing in again needs the password and a code', async () => {
        await button('Sign out alex').click();
        await button('Sign out alex').waitFor({ state: 'detached' });
        await page.goto(`${url}/apps/site`);
        await field('Name').fill('alex');
        await field('Password').fill(PASSWORD);
        await button('Sign in').click();
        await field('Code from your app').fill(recoveryCodes[0]);
        await button('Continue').click();
        await page.waitForURL('**/apps/site');
    });

    await step('removing an app needs them once more, and it can come back', async () => {
        const remove = async (code) => {
            await button('Remove site').first().click();
            await field('Password').fill(PASSWORD);
            await field('Code from your app').fill(code);
            await button('Remove site').last().click();
        };
        await remove(recoveryCodes[0]); // used already
        await sees('invalid');
        assert.match(await machine.run('list', 'site'), /before deploy/);
        await page.keyboard.press('Escape');
        await remove(recoveryCodes[1]);
        await sees('site is removed.');
        await button('Bring it back').click();
        await sees('site is back.');
        assert.match(await machine.run('list', 'site'), /before deploy/);
    });

    /** The content of what the browser saves after the work. */
    const saved = async (work) => {
        const [download] = await Promise.all([page.waitForEvent('download'), work()]);
        return { name: download.suggestedFilename(), path: await download.path() };
    };

    await step('files are found, looked at and downloaded, also an earlier version', async () => {
        const data = `${machine.home}/data`;
        const picture = randomBytes(3_000_000);
        const odd = "a 'quoted' & odd, näme #1.txt";
        fs.mkdirSync(`${data}/pictures/old`, { recursive: true });
        fs.writeFileSync(`${data}/pictures/old/one.raw`, picture);
        fs.writeFileSync(`${data}/pictures/${odd}`, 'hello');
        fs.writeFileSync(`${data}/index.html`, '<script>alert(1)</script>');
        fs.symlinkSync('pictures', `${data}/current`);
        await machine.run('now', 'site');
        await page.goto(`${url}/apps/site/files`);
        await page.getByRole('row', { name: 'pictures' }).waitFor({ timeout: 60_000 }); // goes past folders with one folder
        const link = page.getByRole('row', { name: 'current' });
        assert.equal(await link.getByRole('checkbox').count(), 0, 'the vault cannot put a link into a download');
        await page.getByRole('row', { name: 'index.html' }).click();
        await sees('Version 2 of 2');
        await button('Look at it').click();
        await sees('<script>alert(1)</script>');
        await page.keyboard.press('Escape');
        await page.getByRole('slider').press('Home');
        await sees('Version 1 of 2');
        const earlier = await saved(() => button('Download').click());
        assert.equal(earlier.name, 'index.html');
        assert.equal(fs.readFileSync(earlier.path, 'utf8'), 'x'.repeat(100_000));

        await page.getByRole('row', { name: 'pictures' }).click();
        await page.getByRole('row', { name: odd }).waitFor();
        await page.getByRole('grid').focus();
        for (const key of [' ', 'ArrowDown', ' ']) await page.keyboard.press(key);
        await sees('2 chosen');
        const zip = await saved(() => button('Download').click());
        assert.equal(zip.name, 'site-2.zip');
        await run('unzip', ['-q', zip.path, '-d', `${folder}/zip`], {});
        assert.ok(fs.readFileSync(`${folder}/zip/old/one.raw`).equals(picture));
        assert.equal(fs.readFileSync(`${folder}/zip/${odd}`, 'utf8'), 'hello');

        await field('Search in all backups').fill('one.r');
        await button('Search').click();
        await page.getByRole('row', { name: 'one.raw' }).click();
        const found = await saved(() => button('Download').click());
        assert.ok(fs.readFileSync(found.path).equals(picture));

        await field('What is different from').selectOption('1');
        await page.getByRole('row', { name: 'New' }).nth(4).waitFor();
        assert.equal(await page.getByRole('row').count(), 6);
    });

    await step('the page follows a backup, and what was there before stays', async () => {
        await page.goto(`${url}/apps/site`);
        const isPoll = (response) => response.request().headers()['x-inertia-partial-data']?.includes('shelf');
        const poll = page.waitForResponse(isPoll, { timeout: 30_000 });
        await button('Back up now').click();
        const toast = page.getByText('Its machines start within 5 minutes.');
        await toast.waitFor();
        await button('Show what each backup would free').click();
        await sees('frees');
        await poll;
        await machine.run('now', 'site', '--label', 'asked for');
        await page.getByText('asked for').waitFor({ timeout: 30_000 });
        await sees('frees');
        assert.ok(await toast.isVisible());
        await button('Close').click();
        await toast.waitFor({ state: 'detached' });
    });

    await step('an upload that was cut off goes on after the page was closed', async () => {
        const [large, other] = [`${folder}/disk.img`, `${folder}/other/disk.img`];
        const content = randomBytes(3 * PIECE + 5);
        fs.writeFileSync(large, content);
        fs.mkdirSync(`${folder}/other`);
        fs.writeFileSync(other, 'x');
        page.on('dialog', (dialog) => dialog.accept()); // the page warns before it is closed
        await machine.run('upload', `${machine.home}/data`);
        await page.reload();
        await page.getByRole('link', { name: 'Archives', exact: true }).click();
        await sees('can also read all of it');
        await page.evaluate(() => {
            const send = XMLHttpRequest.prototype.send;
            XMLHttpRequest.prototype.send = function (body) {
                if (body instanceof ArrayBuffer) console.error('The page stops for as long as these bytes are copied');
                send.call(this, body);
            };
        });
        proxy.lets = 2;
        await page.getByLabel('Files', { exact: true }).setInputFiles(large);
        await field('Name').fill('old disk');
        await button('Upload').click();
        await sees('The server cannot be reached or is busy');
        await page.reload();
        await sees('It is not sent from this page now');
        assert.equal(proxy.pieces.length, 2);

        await button('Go on').click();
        const again = page.getByRole('dialog').getByLabel('Files', { exact: true });
        await again.setInputFiles(other);
        await sees('These are not the same files');
        proxy.lets = Infinity;
        await again.setInputFiles(large);
        await page.getByText('Done, checked').waitFor({ timeout: 60_000 });
        assert.deepEqual(proxy.pieces.toSorted(), [0, 1, 2, 3], 'no piece is sent twice');
        await page.getByRole('link', { name: 'Open its files' }).click();
        await page.getByRole('row', { name: 'disk.img' }).click({ timeout: 60_000 });
        const back = await saved(() => button('Download').click());
        assert.ok(fs.readFileSync(back.path).equals(content));
    });

    await step('an upload waits for the server, and a lost answer does not stop it', async () => {
        const image = `${folder}/second.img`;
        fs.writeFileSync(image, randomBytes(2 * PIECE + 5));
        let isFull = true;
        await page.route('**/-/uploads/*', async (route) => {
            const response = await route.fetch();
            await route.fulfill({ response, json: { ...(await response.json()), ...(isFull && { until: 1 }) } });
        });
        proxy.pieces.length = 0;
        proxy.late = 2;
        await page.getByRole('link', { name: 'Archives', exact: true }).click();
        await page.getByLabel('Files', { exact: true }).setInputFiles(image);
        await button('Upload').click();
        await sees('The server saves this first, and then takes the rest');
        assert.deepEqual(proxy.pieces, [0]);
        isFull = false;
        await page.getByText('Done, checked').nth(1).waitFor({ timeout: 60_000 });
        assert.deepEqual(proxy.pieces.toSorted(), [0, 1, 2]);
        await page.unroute('**/-/uploads/*');
    });

    await step('the page asks for the password again when it was given too long ago', async () => {
        await machine.run('now', 'site', '--label', 'a mistake');
        await page.goto(`${url}/apps/site`);
        await page.getByRole('button', { name: /a mistake/ }).click();
        await button('Move to the trash').click();
        const dialog = page.getByRole('dialog');
        await dialog.getByText('It is deleted for good').waitFor();
        assert.equal(await field('Password').count(), 0, 'it was given a moment ago');
        await page.clock.setSystemTime(Date.now() + 11 * 60_000);
        await button('Move to the trash').click();
        await field('Password').fill(PASSWORD);
        await field('Code from your app').fill(recoveryCodes[2]);
        await button('Move to the trash').click();
        await dialog.waitFor({ state: 'detached' });
        await page.clock.setSystemTime(Date.now());
        const backups = JSON.parse(await machine.run('list', 'site', '--json'));
        assert.deepEqual(
            backups.filter(({ trashed }) => trashed !== null).map(({ label }) => label),
            ['a mistake'],
        );
    });

    await step('the off-site copy has everything, also this panel, and the kit opens it', async () => {
        const place = `${folder}/offsite`;
        await run(PANEL_BIN, ['panel:copy'], options);
        await page.getByRole('link', { name: 'Admin' }).click();
        await button('Choose a place').click();
        await field('Kind').selectOption('folder');
        await field('Folder').fill('not/absolute');
        await button('Try it and copy everything').click(); // the password was given a moment ago
        await page.getByRole('dialog').getByRole('alert').filter({ hasText: /./ }).first().waitFor();
        await field('Folder').fill(place);
        await button('Try it and copy everything').click();
        await sees('Save the recovery kit now');
        assert.equal(await page.getByText('This panel is not in the copy yet').count(), 0);
        await button('Download the kit').click();
        // As when the password was given too long ago. A page of the panel must not be saved in place of the kit.
        const refusal = { status: 423, contentType: 'application/json', body: '{"message":"Password required"}' };
        await page.route('**/admin/offsite/kit', (route) => route.fulfill(refusal), { times: 1 });
        const early = page.waitForEvent('download', { timeout: 2000 }).then(
            () => 'a file',
            () => 'none',
        );
        await button('Download it').click();
        assert.equal(await early, 'none');
        await field('Password').fill(PASSWORD);
        await field('Code from your app').fill(recoveryCodes[3]);
        const kit = await saved(() => button('Download it').click());
        assert.equal(kit.name, 'respaldo-recovery.txt');
        await button('I have kept it').click();
        await button('Recovery kit').waitFor();
        const password = fs.readFileSync(kit.path, 'utf8').match(/^Recovery password: +(\S+)$/m)[1];
        const restic = (...args) =>
            run(RESTIC, ['-r', place, ...args], { env: { ...process.env, RESTIC_PASSWORD: password } });
        await page.reload();
        while ((await page.getByText('The last full copy was made').count()) === 0) {
            await page.waitForTimeout(1000);
            await page.reload();
        }
        await restic('restore', 'latest', '--tag', 'alex.site', '--target', `${folder}/restored`);
        assert.ok(fs.existsSync(`${folder}/restored/apps/alex.site/config`));
        assert.match(await restic('ls', 'latest', '--tag', 'panel'), /panel\.sqlite/);
    });

    await step('a new panel starts with the copy, and the same person signs in', async () => {
        assert.equal(fs.statSync(`${COPY}/key`).mode & 0o777, 0o600);
        const second = await startPanel({ port: 7803, data: `${folder}/new-server` });
        assert.equal(second.code, '');
        await page.context().clearCookies();
        await page.goto(`${second.url}/sign-in`);
        await field('Name').fill('alex');
        await field('Password').fill(PASSWORD);
        await button('Sign in').click();
        await field('Code from your app').fill(codeOf(key));
        await button('Continue').click();
        await button('Sign out alex').waitFor();
    });

    const isExpected = (problem) =>
        /status of 422|status of 423|status of 404|ERR_EMPTY_RESPONSE|ERR_CONNECTION|ERR_SOCKET/.test(problem);
    assert.deepEqual(
        problems.filter((problem) => !isExpected(problem)),
        [],
    );
    await browser.close();
}

main()
    .catch(async (error) => {
        process.exitCode = 1; // first, because what follows can fail too
        console.error(error);
        console.error(`The page said:\n${await page?.locator('body').innerText()}`);
        await page?.screenshot({ path: 'target/browser.png', fullPage: true });
        console.error('A picture of it is in target/browser.png');
    })
    .finally(() => {
        stop();
        process.exit();
    });
