/** The third argument of Playwright's `route` can only be `times`. See tests/helpers/route-once.ts. */
const noTimedRoute = {
	create: (context) => ({
		CallExpression(node) {
			if (node.callee.type === 'MemberExpression' && node.callee.property.name === 'route' && node.arguments.length > 2) {
				context.report({ node: node.arguments[2], message: 'A route with `times` can hide replies from the test. Use routeOnce from apps/web/tests/helpers/route-once.ts.' });
			}
		}
	})
};

export default { meta: { name: 'nntune' }, rules: { 'no-timed-route': noTimedRoute } };
