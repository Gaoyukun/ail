export type FieldKind = "string" | "enum" | "integer" | "number" | "boolean";

export interface FormField {
  readonly name: string;
  readonly kind: FieldKind;
  readonly required: boolean;
  readonly title: string | null;
  readonly description: string | null;
  readonly options: readonly string[];
  readonly initial: string | boolean;
}

export type SchemaForm =
  | { readonly kind: "form"; readonly fields: readonly FormField[] }
  | { readonly kind: "unsupported"; readonly path: string; readonly reason: string };

export type RawValues = Readonly<Record<string, string | boolean>>;

export type FieldError = "required" | "integer" | "number";

export type InputValue = string | number | boolean;

export type FormInputs =
  | { readonly ok: true; readonly inputs: Readonly<Record<string, InputValue>> }
  | { readonly ok: false; readonly errors: Readonly<Record<string, FieldError>> };

const TOP_KEYS: readonly string[] = Object.freeze(["type", "properties", "required", "additionalProperties", "title", "description"]);

const FIELD_KEYS: readonly string[] = Object.freeze(["type", "enum", "default", "title", "description"]);

const FIELD_TYPES: readonly string[] = Object.freeze(["string", "integer", "number", "boolean"]);

class Unsupported extends Error {
  readonly path: string;
  readonly reason: string;

  constructor(path: string, reason: string) {
    super(`${path}: ${reason}`);
    this.path = path;
    this.reason = reason;
  }
}

const isRecord = (value: unknown): value is Readonly<Record<string, unknown>> =>
  value !== null && typeof value === "object" && !Array.isArray(value);

const join = (path: string, key: string): string => (path === "" ? key : `${path}.${key}`);

const onlyKeys = (value: Readonly<Record<string, unknown>>, allowed: readonly string[], path: string): void => {
  const extra = Object.keys(value).find((key) => !allowed.includes(key));
  if (extra !== undefined) {
    throw new Unsupported(join(path, extra), "keyword");
  }
};

const text = (value: unknown, path: string): string | null => {
  if (value === undefined) {
    return null;
  }
  if (typeof value !== "string") {
    throw new Unsupported(path, "not a string");
  }
  return value;
};

const matchesKind = (kind: FieldKind, value: unknown, options: readonly string[]): boolean => {
  switch (kind) {
    case "string":
      return typeof value === "string";
    case "enum":
      return typeof value === "string" && options.includes(value);
    case "integer":
      return typeof value === "number" && Number.isSafeInteger(value);
    case "number":
      return typeof value === "number" && Number.isFinite(value);
    case "boolean":
      return typeof value === "boolean";
  }
};

const enumOptions = (value: unknown, path: string): readonly string[] => {
  if (!Array.isArray(value) || value.length === 0 || !value.every((item) => typeof item === "string")) {
    throw new Unsupported(path, "enum is not a non-empty list of strings");
  }
  return value;
};

const field = (name: string, schema: unknown, required: boolean): FormField => {
  const path = `properties.${name}`;
  if (!isRecord(schema)) {
    throw new Unsupported(path, "not an object");
  }
  onlyKeys(schema, FIELD_KEYS, path);
  const type = schema["type"];
  if (typeof type !== "string" || !FIELD_TYPES.includes(type)) {
    throw new Unsupported(join(path, "type"), `type ${JSON.stringify(type ?? null)}`);
  }
  const hasEnum = schema["enum"] !== undefined;
  if (hasEnum && type !== "string") {
    throw new Unsupported(join(path, "enum"), `enum on a ${type}`);
  }
  const options = hasEnum ? enumOptions(schema["enum"], join(path, "enum")) : [];
  const kind = (hasEnum ? "enum" : type) as FieldKind;
  const fallback = schema["default"];
  if (fallback !== undefined && !matchesKind(kind, fallback, options)) {
    throw new Unsupported(join(path, "default"), `default ${JSON.stringify(fallback)} does not fit ${kind}`);
  }
  const initial =
    kind === "boolean"
      ? fallback === true
      : typeof fallback === "string" || typeof fallback === "number"
        ? String(fallback)
        : "";
  return {
    name,
    kind,
    required,
    title: text(schema["title"], join(path, "title")),
    description: text(schema["description"], join(path, "description")),
    options,
    initial,
  };
};

const requiredNames = (value: unknown, names: readonly string[]): readonly string[] => {
  if (value === undefined) {
    return [];
  }
  if (!Array.isArray(value) || !value.every((item) => typeof item === "string")) {
    throw new Unsupported("required", "not a list of property names");
  }
  const unknown = value.find((name) => !names.includes(name));
  if (unknown !== undefined) {
    throw new Unsupported("required", `${unknown} is not a property`);
  }
  return value;
};

const parseForm = (schema: unknown): readonly FormField[] => {
  if (!isRecord(schema)) {
    throw new Unsupported("", "the schema is not an object");
  }
  onlyKeys(schema, TOP_KEYS, "");
  if (schema["type"] !== "object") {
    throw new Unsupported("type", `type ${JSON.stringify(schema["type"] ?? null)}`);
  }
  if (schema["additionalProperties"] !== undefined && schema["additionalProperties"] !== false) {
    throw new Unsupported("additionalProperties", "only false is supported");
  }
  text(schema["title"], "title");
  text(schema["description"], "description");
  const properties = schema["properties"] ?? {};
  if (!isRecord(properties)) {
    throw new Unsupported("properties", "not an object");
  }
  const names = Object.keys(properties);
  const required = requiredNames(schema["required"], names);
  return names.map((name) => field(name, properties[name], required.includes(name)));
};

export const schemaForm = (schema: unknown): SchemaForm => {
  try {
    return { kind: "form", fields: parseForm(schema) };
  } catch (error) {
    if (error instanceof Unsupported) {
      return { kind: "unsupported", path: error.path, reason: error.reason };
    }
    throw error;
  }
};

export const initialValues = (fields: readonly FormField[]): RawValues =>
  Object.fromEntries(fields.map((item) => [item.name, item.initial]));

const INTEGER = /^-?\d+$/;

const NUMBER = /^-?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/;

type Converted =
  | { readonly kind: "value"; readonly value: InputValue }
  | { readonly kind: "absent" }
  | { readonly kind: "error"; readonly error: FieldError };

const valueOf = (value: InputValue): Converted => ({ kind: "value", value });

const errorOf = (error: FieldError): Converted => ({ kind: "error", error });

const convert = (item: FormField, raw: string | boolean | undefined): Converted => {
  if (item.kind === "boolean") {
    return valueOf(raw === true);
  }
  const value = typeof raw === "string" ? raw : "";
  const trimmed = value.trim();
  if (trimmed === "") {
    return item.required ? errorOf("required") : { kind: "absent" };
  }
  switch (item.kind) {
    case "string":
    case "enum":
      return valueOf(value);
    case "integer":
      return INTEGER.test(trimmed) && Number.isSafeInteger(Number(trimmed)) ? valueOf(Number(trimmed)) : errorOf("integer");
    case "number":
      return NUMBER.test(trimmed) ? valueOf(Number(trimmed)) : errorOf("number");
  }
};

export const formInputs = (fields: readonly FormField[], raw: RawValues): FormInputs => {
  const inputs: Record<string, InputValue> = {};
  const errors: Record<string, FieldError> = {};
  for (const item of fields) {
    const converted = convert(item, raw[item.name]);
    if (converted.kind === "value") {
      inputs[item.name] = converted.value;
    } else if (converted.kind === "error") {
      errors[item.name] = converted.error;
    }
  }
  return Object.keys(errors).length > 0 ? { ok: false, errors } : { ok: true, inputs };
};
