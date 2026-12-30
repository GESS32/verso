# Pipelines

A pipeline connects tools, so that one can use the result of another. The model thinks up a prompt, ComfyUI makes the
picture, and the model writes a post about it. You describe the steps in a JSON file and need no code.

- [Run a ready pipeline](#run-a-ready-pipeline) · [Write your own](#write-your-own)
- [The same for every item](#the-same-for-every-item) · [A step that decides what is next](#a-step-that-decides-what-is-next)
- [When a step fails](#when-a-step-fails) · [Offer a pipeline as a form](#offer-a-pipeline-as-a-form) · [A draft](#a-draft)
- [An example from start to finish: game assets](game-assets.md)

## Run a ready pipeline

```sh
verso pipelines templates                 # the pipelines this station offers
verso pipelines templates ID              # the fields of one and a command to run it
```

A new station has none. [Add one](#offer-a-pipeline-as-a-form) or write your own.

## Write your own

Save this as `post.json`. It needs [`verso/ask` and `verso/image`](../apps/station/tools/README.md#models), a chat model
that can read images, and ComfyUI.

```json
{"name": "picture and post",
 "steps": [
  {"id": "idea", "tool_id": "verso/ask", "input": {"prompt": "Write one prompt for an image generator…"}},
  {"id": "img",  "tool_id": "verso/image", "input": {"prompt": "{{idea.answer}}"}},
  {"id": "post", "tool_id": "verso/ask", "input": {"prompt": "Write a short post about this picture", "image": "{{img.file}}"}}]}
```

```sh
P=$(verso pipelines create post.json)
verso pipelines wait "$P"
verso pipelines download "$P" -o out
```

The files of each step are in a folder with its name, such as `out/img`.

**References** stand in the texts of `input` and lead only to earlier steps. `{{step.field}}` is a field of its result,
with dots for deeper ones: `{{step.items.0}}`. A text that is one reference keeps the type of the value; inside a longer
text it becomes text. A list in a text field becomes JSON. `{{step.file}}` is the first file of the step, only as the
whole value of a file field. `"after": ["step"]` waits without passing anything.

**Order.** A step becomes an ordinary job when the steps it refers to have succeeded, so steps that do not depend on each
other are ready at the same time. The queue then groups the steps of all pipelines [by engine](engines.md#the-queue).
`"allow_engine_switch": true` is consent for all steps.

## The same for every item

A step with `foreach` has a list and steps of its own:

```json
{"id": "scenes", "foreach": "{{idea.list}}", "steps": [
  {"id": "img",  "tool_id": "verso/image", "input": {"prompt": "{{item.prompt}}"}},
  {"id": "text", "tool_id": "verso/ask", "input": {"prompt": "Describe it", "image": "{{img.file}}"}}]},
{"id": "post", "tool_id": "verso/ask", "input": {"prompt": "Write a post about these pictures: {{scenes.text.answer}}"}}
```

- The list is a reference, a list written out, or a text whose lines are the items. An empty list is not an error.
- `{{item}}` is the item, `{{item.field}}` its field. Each item goes at its own pace.
- A list may hold another `foreach`, up to 8 in one another.
- A later step waits for all items and gets their values as a list in order. `{{scenes.img.file}}` is a list of files,
  for a field of type `files`; such a field can also be put together: `["{{intro.file}}", "{{scenes.img.file}}"]`.
- If one item fails, the others finish, the later steps do not start, and resuming repeats only what failed.

## A step that decides what is next

A step with `"plan": true` returns `steps` in its result, and they are added to the pipeline. This is how a model can
check a picture and have it drawn again.

- `"like": "img"` copies a step; `input` next to it replaces single fields.
- A step with `"template": true` does not run by itself; a plan copies it.
- "Good": `{"steps": [{"like": "post"}]}`. "Again":
  `{"steps": [{"like": "img", "input": {"prompt": "…"}}, {"like": "check"}]}`. An empty list ends the branch.

A plan may use only the tools of the pipeline's own steps and of its `tools` list, and all steps together may not exceed
`max_steps`, 50 by default and 1000 at most. `verso/ask` with `"json": true` can be such a step.

## When a step fails

A passing failure is tried again by itself, up to twice: the service or the engine cannot be reached, the connection
broke, or the station was restarted. An HTTP service recognizes the repetition by the same `X-Verso-Run-Id`. An error of
the tool itself and the time limit are not repeated.

Otherwise the pipeline becomes `failed`; steps that do not depend on the failed one finish. `verso pipelines resume ID`
goes on from there: successful steps keep their results, the others start again with the active versions of the tools, so
you can fix a tool and continue. Consent to switch engines has to be given again.

While a pipeline is not finished, the files it needs cannot be deleted.

## Offer a pipeline as a form

A station can offer pipelines that people start from a form without seeing the steps. Put them as JSON files into a
directory, name it in `~/.config/verso/server.env`, for example `VERSO_PIPELINES=/srv/verso-pipelines`, and restart the
station. This one writes a prompt for a picture:

```json
{"id": "local/image-prompt", "title": "Image prompt", "titles": {"de": "Bildbeschreibung"},
 "summary": "Write an image prompt for a topic",
 "input": [{"name": "topic", "type": "string", "title": "What to draw", "required": true}],
 "steps": [{"id": "idea", "tool_id": "verso/ask", "input": {"prompt": "Write a prompt: {{input.topic}}"}}]}
```

`input` has the same [fields](tools.md#input-fields) as a manifest. `{{input.field}}` is what the person entered; references
inside it are not looked for. An optional field left empty is an empty text, or no field at all if the step has only
that reference. The files are read on every request, so a new one appears without a restart; one with a mistake is skipped,
and the log says why.

```sh
verso pipelines templates                                       # the list; with an ID, its fields and a command
verso pipelines run local/image-prompt topic="a fox in a forest" -o out
```

## A draft

`POST /api/v1/pipelines/validate` checks a pipeline without starting it and returns all mistakes at once. It is stricter
than a start: files may come only from references, a result field must be declared in the `output.result` of its tool,
every tool must be available, and there may be at most 100 steps.

This is how a model builds a pipeline in chat: it looks the tools up with `list_tools`, sends `draft_pipeline`, corrects
what is reported, and the client shows the draft as a form. It starts only when the person presses the button.
