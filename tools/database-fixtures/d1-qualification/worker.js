// LOCAL ONLY. Tests Cloudflare's actual Workers D1 binding, not the hosted
// account/database REST endpoint or its authentication/atomicity contract.
export default {
  async fetch(request, env) {
    if (request.method !== "POST" || new URL(request.url).pathname !== "/batch") {
      return Response.json({ error: "Use POST /batch on the disposable local fixture" }, { status: 404 });
    }
    const body = await request.json();
    if (!Array.isArray(body.batch) || body.batch.length === 0 || body.batch.length > 128) {
      return Response.json({ error: "Expected one to 128 local qualification statements" }, { status: 400 });
    }
    try {
      const statements = body.batch.map(({ sql, params = [] }) => env.DB.prepare(sql).bind(...params));
      const results = await env.DB.batch(statements);
      return Response.json({ success: true, results });
    } catch (error) {
      return Response.json({ success: false, error: String(error.cause?.message ?? error.message ?? error) });
    }
  }
};
