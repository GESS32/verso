"""A form built from the JSON schema of a tool: its settings and the input of a task are described alike.
What the station declares is shown by its type; a value is checked here before it is sent."""
import engines


def text_of(value):
    return "" if value is None else str(value).lower() if isinstance(value, bool) else str(value)


def plain(number):
    """A limit of a schema as people write it: 2147483000 and 0.5, not 2.14748e+09 and 1.0."""
    return str(int(number)) if number == int(number) else str(number)


class SchemaForm(engines.Form):
    """`describe` turns a schema into the fields of `Form.fill`, `read` turns a text back into a value."""

    def describe(self, schema, values, tell_default=False):
        """The fields in the order of the schema, filled with `values` or the defaults."""
        tr, required, fields = self.station.tr, schema.get("required") or [], []
        self.props = schema.get("properties") or {}
        for name in schema.get("x-verso-order") or list(self.props):
            p = self.props[name]
            start = text_of(p.get("default"))
            listed = (p.get("items") or {}).get("format") == "verso-upload"
            kind = ("switch" if p.get("type") == "boolean" else "choice" if p.get("enum") else
                    "path" if p.get("format") == "path" else "file" if p.get("format") == "verso-upload" or listed else
                    "number" if p.get("type") in ("integer", "number") else "text")
            detail = [self.text(p["description"])] if p.get("description") else []
            low, high = p.get("minimum"), p.get("maximum")
            if low is not None and high is not None:
                detail.append(tr("from {low} to {high}", low=plain(low), high=plain(high)))
            if tell_default and start and kind not in ("switch", "choice"):
                detail.append(tr("By default: {v}", v=start))
            choices = [{"choice_id": o, "title": o} for o in p.get("enum") or []]
            if choices and not start and name not in required:      # nothing is chosen for the user
                choices.insert(0, {"choice_id": "", "title": "Not set"})
            fields.append({"field_id": name, "title": p.get("title") or name, "kind": kind,
                           "detail": " \u00b7 ".join(detail), "default": text_of(values.get(name, p.get("default"))),
                           "required": name in required and not start, "choices": choices})
            if listed:      # one field for several files; the others take one each
                fields[-1]["count"] = (p.get("minItems") or 0, p.get("maxItems") or 100)
        return fields

    def read(self, name, text):
        """The value of a field as its type; None is the default. ValueError tells what is wrong with it."""
        p, tr = self.props[name], self.station.tr
        if text == "":
            return None
        value = text
        if p.get("type") == "boolean":
            value = text == "true"
        elif p.get("type") in ("integer", "number"):
            whole = p["type"] == "integer"
            try:
                value = int(text) if whole else float(text.replace(",", "."))
            except ValueError:
                raise ValueError(tr("must be a whole number" if whole else "must be a number")) from None
            low, high = p.get("minimum"), p.get("maximum")
            if not (low is None or value >= low):
                raise ValueError(tr("must be at least {v}", v=plain(low)))
            if not (high is None or value <= high):
                raise ValueError(tr("must be at most {v}", v=plain(high)))
        elif p.get("format") == "path" and not text.startswith("/"):
            raise ValueError(tr("must be a full path that starts with /"))
        return None if "default" in p and value == p["default"] else value
