// A proxy on loopback in front of the real API and the real sites. A test can switch the version of each, as a release and a rollback do.
// It writes down whose cookie each request had. Accounts and songs are made up.
import http from 'node:http';
import { expect, type Page } from '@playwright/test';

const env = (name: string) => Number(process.env[name]);
export const PORT = env('PROXY_PORT'), ORIGIN = `http://localhost:${PORT}`, A = 'pl-a', B = 'pl-b';
const SITE = { before: env('SITE_BEFORE'), landed: env('SITE_LANDED') }, API = { before: env('API_BEFORE'), landed: env('API_LANDED'), back: env('API_BACK') };
/** The four moments. The deploy sends out the API first. The rollback takes back only the API. */
export const MOMENTS = { before: ['before', 'before'], between: ['landed', 'before'], released: ['landed', 'landed'], back: ['back', 'landed'] } as const;
export type Moment = keyof typeof MOMENTS;
let api = API.before, site = SITE.before;
export function go(moment: Moment) { const [a, s] = MOMENTS[moment]; api = API[a]; site = SITE[s]; }

export type Entry = { who: string; method: string; path: string; status: number | string; named: boolean };
export const log: Entry[] = [];
/** True cuts the request off before the API. `lose` lets the API answer, and the page never hears. */
export const fault: { cut?: (e: Entry) => boolean; lose?: (e: Entry) => boolean } = {};

const owners = new Map<string, string>(), links = new Map<string, string>();
let visit = 0, passkeyFor = '';
const session = (text?: string) => /nntune-session=([^;]+)/.exec(text ?? '')?.[1];
const address = () => `10.9.${++visit >> 8}.${visit & 255}`;
type Reply = { status: number; headers: http.IncomingHttpHeaders; body: Buffer };
const ask = (port: number, method: string, path: string, headers: http.OutgoingHttpHeaders, body: Buffer) => new Promise<Reply>((done, fail) => {
	http.request({ host: '127.0.0.1', port, method, path, headers: { ...headers, 'content-length': body.length }, agent: false }, (reply) => {
		const parts: Buffer[] = [];
		reply.on('data', (part) => parts.push(part)).on('end', () => done({ status: reply.statusCode!, headers: reply.headers, body: Buffer.concat(parts) })).on('error', fail);
	}).on('error', fail).end(body);
});
export const proxy = http.createServer(async (req, res) => {
	const parts: Buffer[] = [];
	for await (const part of req) parts.push(part as Buffer);
	const body = Buffer.concat(parts), path = req.url!, method = req.method!;
	const send = ({ status, headers, body }: Reply) => {
		if (res.destroyed) return;
		for (const [key, value] of Object.entries(headers)) if (value !== undefined && !/^(connection|content-length|transfer-encoding|keep-alive)$/.test(key)) res.setHeader(key, value);
		// A new connection each time, because Chrome quietly repeats a request when a reused one breaks.
		res.setHeader('connection', 'close');
		res.writeHead(status).end(body);
	};
	const entry: Entry = { who: owners.get(session(req.headers.cookie) ?? '') ?? 'nobody', method, path, status: '…', named: !!req.headers['x-nntune-page'] };
	try {
		if (!path.startsWith('/v1/') && path !== '/api/library') return send(await ask(site, method, path, { ...req.headers, connection: 'close', 'accept-encoding': 'identity' }, body));
		log.push(entry);
		if (fault.cut?.(entry)) { entry.status = 'cut'; return void req.socket.destroy(); }
		if (path === '/v1/auth/passkey/login/start') {
			passkeyFor = JSON.parse(body.toString()).email; entry.status = 200;
			return void res.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ challenge: 'Y2hhbGxlbmdl', rp_id: 'localhost', allow_credentials: [] }));
		}
		// A made-up passkey is answered with a sign-in link of the same account. The API refuses a link while someone else is signed in and a passkey not, so that cookie stays behind.
		const passkey = path === '/v1/auth/passkey/login/finish', to = passkey ? '/v1/auth/magic/finish' : path;
		const sent = passkey ? Buffer.from(JSON.stringify({ token: await link(passkeyFor.split('@')[0]!) })) : body;
		const headers: http.OutgoingHttpHeaders = { 'x-test-ip': address() };
		for (const key of ['cookie', 'content-type', 'x-nntune-session-binding', 'x-nntune-page']) if (req.headers[key]) headers[key] = req.headers[key] as string;
		if (passkey) headers['cookie'] = (req.headers.cookie ?? '').split('; ').filter((c) => !c.includes('nntune-session=')).join('; ');
		const reply = await ask(api, method, to, headers, sent), fresh = session(reply.headers['set-cookie']?.join(';'));
		if (fresh) owners.set(fresh, to === '/v1/auth/magic/finish' ? links.get(JSON.parse(sent.toString()).token) ?? 'nobody' : entry.who);
		entry.status = reply.status;
		if (fault.lose?.(entry)) { entry.status = `${reply.status} lost`; return void req.socket.destroy(); }
		send(reply);
	} catch (cause) { entry.status = `proxy: ${String(cause)}`; req.socket.destroy(); }
});

const sql = async (path: string, text: string) => {
	const reply = await ask(API.landed, 'POST', path, {}, Buffer.from(text));
	if (reply.status !== 200) throw new Error(reply.body.toString());
	return JSON.parse(reply.body.toString());
};
export const exec = (text: string) => sql('/__test/sql', text);
export const rows = (text: string) => sql('/__test/rows', text) as Promise<any[]>;

async function link(user: string): Promise<string> {
	const email = `${user}@example.test`, at = api;
	expect((await ask(at, 'POST', '/v1/auth/magic/start', { 'content-type': 'application/json', 'x-test-ip': address() }, Buffer.from(JSON.stringify({ email })))).status).toBeLessThan(300);
	const { token } = JSON.parse((await ask(at, 'GET', `/__test/mail?${email}`, {}, Buffer.alloc(0))).body.toString());
	links.set(token, user);
	return token;
}
export async function signIn(tab: Page, user: string) {
	await tab.goto(`${ORIGIN}/auth/magic?token=${await link(user)}`);
	await tab.getByRole('button', { name: 'Sign in with this link' }).click();
	await tab.waitForURL(`${ORIGIN}/library`);
	await quiet(tab);
}
export async function quiet(tab: Page) {
	await tab.waitForLoadState('networkidle');
	await expect.poll(() => log.filter(({ status }) => status === '…').length).toBe(0);
	await tab.waitForTimeout(250);
}
