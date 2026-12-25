// Only for the disposable local authentication fixture. Credentials and URLs
// are passed in the child process environment, never printed.
const { chromium } = require(process.env.NEXTCLOUD_FIXTURE_PLAYWRIGHT);
let stage = 'launch';

async function main() {
  const browser = await chromium.launch({
    executablePath: process.env.NEXTCLOUD_FIXTURE_BROWSER,
    headless: true,
  });
  try {
    const page = await browser.newPage();
    if (process.env.NEXTCLOUD_FIXTURE_OIDC === 'yes') {
      page.on('response', response => {
        if (response.request().isNavigationRequest()) {
          process.stderr.write(`OIDC navigation ${new URL(response.url()).hostname} ${response.status()}\n`);
        }
      });
    }
    stage = 'open authorization';
    await page.goto(process.env.NEXTCLOUD_FIXTURE_LOGIN_URL, { waitUntil: 'domcontentloaded' });
    stage = 'open login';
    await page.locator('a').filter({ hasText: 'Log in' }).first().click({ force: true, timeout: 5000 });
    await page.waitForLoadState('domcontentloaded', { timeout: 5000 });
    if (process.env.NEXTCLOUD_FIXTURE_OIDC === 'yes') {
      stage = 'open OIDC provider';
      await page.getByText('Login with FixtureOIDC', { exact: true }).click({ force: true, timeout: 5000 });
      await page.waitForLoadState('domcontentloaded', { timeout: 5000 });
    }
    const username = process.env.NEXTCLOUD_FIXTURE_OIDC === 'yes' ? 'input[name="username"]' : 'input[name="user"]';
    stage = 'locate username';
    if (process.env.NEXTCLOUD_FIXTURE_OIDC === 'yes') {
      await page.locator(username).waitFor({ timeout: 10000 }).catch(async error => {
        const body = await page.locator('body').innerText();
        const reason = ['Invalid parameter', 'HTTPS required', 'Internal Server Error', 'Access forbidden', 'Client not found', 'Bad Request', 'redirect_uri', 'Discovery'].find(s => body.includes(s));
        process.stderr.write(`OIDC sign-in unavailable (${reason || 'unexpected page'})\n`);
        throw error;
      });
    }
    await page.locator(username).fill(process.env.NEXTCLOUD_FIXTURE_USERNAME);
    stage = 'submit credentials';
    await page.locator('input[name="password"]').fill(process.env.NEXTCLOUD_FIXTURE_LOGIN_PASSWORD);
    const submit = process.env.NEXTCLOUD_FIXTURE_OIDC === 'yes' ? '#kc-login' : 'button[type="submit"]';
    // The first OIDC callback provisions a new Nextcloud account before redirecting.
    await page.locator(submit).click({ force: true, timeout: 45000 });
    await page.waitForLoadState('domcontentloaded', { timeout: 45000 });
    stage = 'grant access';
    await page.getByRole('button', { name: 'Grant access' }).click({ force: true, timeout: 5000 });
    await page.waitForLoadState('domcontentloaded', { timeout: 5000 });
  } finally {
    await browser.close();
  }
}
main().catch(() => { process.stderr.write(`Fixture browser automation failed at ${stage}\n`); process.exitCode = 1; });
