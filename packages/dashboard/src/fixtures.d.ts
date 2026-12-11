/**
 * `virtual:dashboard-fixtures` (vite.config.ts): the fixture packets by path in the dev server's
 * `fixtures` mode, `null` in every other mode and in every build.
 */
declare module "virtual:dashboard-fixtures" {
  const fixtures: Readonly<Record<string, unknown>> | null;
  export default fixtures;
}
