import js from '@eslint/js';
import globals from 'globals';

// The server is plain Node with no build step. `npm run lint` must exit 0 today.
export default [
  { ignores: ['node_modules/**', 'deploy/**'] },
  js.configs.recommended,
  {
    files: ['**/*.js'],
    languageOptions: {
      ecmaVersion: 2024,
      sourceType: 'module',
      globals: { ...globals.node },
    },
    rules: {
      // The server logs through process.stdout.write so the log line stays greppable.
      'no-console': 'warn',
      'no-unused-vars': ['warn', { argsIgnorePattern: '^_', caughtErrorsIgnorePattern: '^_' }],
      // Empty catch blocks are how this server swallows a parse error on purpose.
      'no-empty': ['error', { allowEmptyCatch: true }],
      // The text sanitizer must name the exact control characters it strips.
      'no-control-regex': 'off',
      eqeqeq: ['error', 'smart'],
    },
  },
];
