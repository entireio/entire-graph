src/InJs.js imports PricingButton and renders `<PricingButton />`, but unlike
Legacy.jsx and Page.tsx there is no CALLS edge from InJs to PricingButton. JSX
component references in a .js file are ignored. Correct output would emit
CALLS InJs -> PricingButton.

check: lacks CALLS JavaScript:src/InJs.js:function:InJs -> TypeScript:src/PricingButton.tsx:function:PricingButton
