const base = '/nasca';

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const { pathname } = url;

    // The Worker route only matches vimanam.dev/nasca and vimanam.dev/nasca/*.
    // Normalize the bare base path to the trailing-slash Starlight entry point.
    if (pathname === base) {
      url.pathname = `${base}/`;
      return Response.redirect(url.toString(), 308);
    }

    if (!pathname.startsWith(`${base}/`)) {
      return new Response('Not found', { status: 404 });
    }

    const response = await env.ASSETS.fetch(request);
    if (response.status !== 404) return response;

    // Serve Starlight's branded 404 page for missing pages under /nasca/.
    // The assets server redirects .html paths, so fetch the clean /404 URL.
    const notFoundUrl = new URL(url);
    notFoundUrl.pathname = `${base}/404`;
    const notFound = await env.ASSETS.fetch(new Request(notFoundUrl, request));
    if (!notFound.ok) return response;
    return new Response(notFound.body, {
      status: 404,
      headers: notFound.headers,
    });
  },
};
