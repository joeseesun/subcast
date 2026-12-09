/** Local rule: design values come from src/tokens.css, never from a literal. */
import stylelint from "stylelint";

const ruleName = "subcast/use-design-tokens";
const messages = stylelint.utils.ruleMessages(ruleName, {
  color: (decl) => `Hard-coded colour (${decl}): use a var() from src/tokens.css.`,
  size: (prop, value) => `Hard-coded ${prop}: ${value}: use a token from src/tokens.css.`,
});

// 0 and hairlines are structural, not a design scale.
const ALLOWED_SIZES = new Set(["0", "1px", "2px", "3px", "4px"]);

const COLOUR_PROPS = [
  /^color$/,
  /^background(-color)?$/,
  /^border(-(top|right|bottom|left|block|inline)(-(start|end))?)?(-color)?$/,
  /^outline(-color)?$/,
  /^fill$/,
  /^stroke$/,
  /^box-shadow$/,
  /^text-shadow$/,
  /^caret-color$/,
  /^accent-color$/,
  /^column-rule(-color)?$/,
  /^text-decoration(-color)?$/,
];
const SIZE_PROPS = [/^font-size$/, /^border-radius$/, /^border-(top|bottom|start-start|start-end|end-start|end-end)-radius$/];

const hasColourLiteral = (value) => /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(/i.test(value);

const rule = (primary) => (root, result) => {
  if (!stylelint.utils.validateOptions(result, ruleName, { actual: primary })) return;

  root.walkDecls((decl) => {
    const prop = decl.prop.toLowerCase();
    const value = decl.value.trim();
    const lower = value.toLowerCase();

    if (COLOUR_PROPS.some((re) => re.test(prop)) && hasColourLiteral(value)) {
      stylelint.utils.report({ message: messages.color(value), node: decl, result, ruleName });
      return;
    }

    if (SIZE_PROPS.some((re) => re.test(prop)) && !/(calc|clamp|min|max)\(/.test(lower)) {
      const bare = lower.split(/\s+/).filter((v) => /^\d+(?:\.\d+)?(px|rem|em|%)$/.test(v) && !ALLOWED_SIZES.has(v));
      if (bare.length) stylelint.utils.report({ message: messages.size(prop, bare[0]), node: decl, result, ruleName });
    }
  });
};

rule.ruleName = ruleName;
rule.messages = messages;

export default stylelint.createPlugin(ruleName, rule);
