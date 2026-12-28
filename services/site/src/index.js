// www goes to the apex; /github/<path> goes to the repository, whose URL is
// set at deploy so pages can link to it.
export default {
	async fetch(request, env) {
		const url = new URL(request.url);
		if (url.hostname.startsWith('www.')) {
			url.hostname = url.hostname.slice(4);
			return Response.redirect(url.href, 301);
		}
		if (url.pathname === '/.well-known/atproto-did') {
			// Verifies the Bluesky handle @portwyn.app.
			return new Response('did:plc:4lsuag2qvximwthjv7sced7u', { headers: { 'content-type': 'text/plain' } });
		}
		const match = url.pathname.match(/^\/github(?:\/(.*))?$/);
		if (match && env.REPOSITORY) {
			return Response.redirect(env.REPOSITORY.replace(/\/?$/, '/') + (match[1] || '') + url.search, 302);
		}
		// Crawlers try /sitemap.xml; Starlight writes a sitemap index.
		if (url.pathname === '/sitemap.xml') {
			url.pathname = '/sitemap-index.xml';
			return Response.redirect(url.href, 301);
		}
		// The compatibility list was at /community/.
		const moved = url.pathname.match(/^\/community(\/.*)?$/);
		if (moved) {
			url.pathname = '/compatibility' + (moved[1] || '/');
			return Response.redirect(url.href, 301);
		}
		const response = await env.ASSETS.fetch(request);
		// Games that arrived after the last site build share one live page.
		const game = url.pathname.match(/^\/compatibility\/([1-9][0-9]{0,9})\/?$/);
		// Steam app IDs are 32-bit; a larger number names no game.
		if (response.status === 404 && game && Number(game[1]) <= 4294967295) {
			return Response.redirect(`${url.origin}/compatibility/game/?id=${game[1]}`, 302);
		}
		return response;
	},
};
