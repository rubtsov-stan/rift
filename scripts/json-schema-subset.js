// A JSON Schema subset, enough for Rift's own schemas, with no packages.
// A schema may use only the keywords below; checkKeywords refuses any
// other, so a keyword this validator would skip cannot hide a hole.
'use strict';

const fs = require('fs');
const path = require('path');

const ANNOTATIONS = new Set(['$schema', '$id', '$defs', 'title', 'description']);
const KEYWORDS = new Set([
  '$ref', 'type', 'properties', 'required', 'additionalProperties', 'items',
  'prefixItems', 'minItems', 'maxItems', 'enum', 'const', 'minimum', 'maximum',
  'minLength', 'pattern', 'oneOf',
]);

// Every *.json schema of a directory, by file name.
function load(dir) {
  const schemas = new Map();
  for (const f of fs.readdirSync(dir).filter((f) => f.endsWith('.json'))) {
    schemas.set(f, JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8')));
  }
  return schemas;
}

function checkKeywords(schema, where) {
  if (typeof schema !== 'object' || schema === null) throw new Error(`${where}: not a schema`);
  for (const [k, v] of Object.entries(schema)) {
    if (!KEYWORDS.has(k) && !ANNOTATIONS.has(k)) throw new Error(`${where}: unsupported keyword ${k}`);
    if (k === 'properties' || k === '$defs') {
      for (const [name, sub] of Object.entries(v)) checkKeywords(sub, `${where}/${k}/${name}`);
    } else if (k === 'items') {
      checkKeywords(v, `${where}/items`);
    } else if (k === 'oneOf' || k === 'prefixItems') {
      v.forEach((sub, i) => checkKeywords(sub, `${where}/${k}/${i}`));
    } else if (k === 'additionalProperties' && v !== false && v !== true) {
      throw new Error(`${where}: additionalProperties must be false, or true where names are open on purpose`);
    }
  }
}

const typeOf = (v) =>
  v === null ? 'null' : Array.isArray(v) ? 'array' : Number.isInteger(v) ? 'integer' : typeof v;

// validator(schemas).validate(schema, value, file) returns errors as a list
// of "path: message"; empty means valid. $ref resolves within `schemas`.
function validator(schemas) {
  function resolve(ref, file) {
    const [target, pointer = ''] = ref.split('#');
    const name = target || file;
    let node = schemas.get(name);
    if (!node) throw new Error(`${file}: $ref to unknown ${ref}`);
    for (const part of pointer.split('/').filter(Boolean)) {
      node = node[part];
      if (node === undefined) throw new Error(`${file}: $ref ${ref} does not resolve`);
    }
    return { schema: node, file: name };
  }

  function validate(schema, value, file, at = '$') {
    const errs = [];
    if (schema.$ref) {
      const r = resolve(schema.$ref, file);
      errs.push(...validate(r.schema, value, r.file, at));
    }
    if (schema.type !== undefined) {
      const types = [].concat(schema.type);
      const t = typeOf(value);
      if (!types.includes(t) && !(t === 'integer' && types.includes('number'))) {
        return [...errs, `${at}: ${t} is not ${types.join('|')}`];
      }
    }
    if ('const' in schema && JSON.stringify(schema.const) !== JSON.stringify(value)) {
      errs.push(`${at}: not ${JSON.stringify(schema.const)}`);
    }
    if (schema.enum && !schema.enum.some((e) => JSON.stringify(e) === JSON.stringify(value))) {
      errs.push(`${at}: ${JSON.stringify(value)} not in ${JSON.stringify(schema.enum)}`);
    }
    if (typeof value === 'number') {
      if (schema.minimum !== undefined && value < schema.minimum) errs.push(`${at}: below ${schema.minimum}`);
      if (schema.maximum !== undefined && value > schema.maximum) errs.push(`${at}: above ${schema.maximum}`);
    }
    if (typeof value === 'string' && schema.minLength !== undefined && value.length < schema.minLength) {
      errs.push(`${at}: shorter than ${schema.minLength}`);
    }
    if (typeof value === 'string' && schema.pattern !== undefined && !new RegExp(schema.pattern, 'u').test(value)) {
      errs.push(`${at}: does not match ${schema.pattern}`);
    }
    if (typeOf(value) === 'object') {
      for (const k of schema.required || []) if (!Object.hasOwn(value, k)) errs.push(`${at}: missing ${k}`);
      for (const [k, v] of Object.entries(value)) {
        // Own names only: "constructor" must not find Object.prototype's.
        const sub = schema.properties && Object.hasOwn(schema.properties, k) ? schema.properties[k] : undefined;
        if (sub) errs.push(...validate(sub, v, file, `${at}.${k}`));
        else if (schema.additionalProperties === false) errs.push(`${at}: unexpected ${k}`);
      }
    }
    if (Array.isArray(value)) {
      if (schema.minItems !== undefined && value.length < schema.minItems) errs.push(`${at}: fewer than ${schema.minItems} items`);
      if (schema.maxItems !== undefined && value.length > schema.maxItems) errs.push(`${at}: more than ${schema.maxItems} items`);
      // As in draft 2020-12: prefixItems checks the first items by position,
      // items checks the rest.
      const prefix = schema.prefixItems || [];
      value.forEach((v, i) => {
        const sub = i < prefix.length ? prefix[i] : schema.items;
        if (sub) errs.push(...validate(sub, v, file, `${at}[${i}]`));
      });
    }
    if (schema.oneOf) {
      const ok = schema.oneOf.filter((s) => validate(s, value, file, at).length === 0).length;
      if (ok !== 1) errs.push(`${at}: matches ${ok} of oneOf, not 1`);
    }
    return errs;
  }

  return { validate };
}

module.exports = { load, checkKeywords, validator };
