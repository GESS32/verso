# Example: game assets from one topic

I gave the station one line, “the workshop of a dwarven blacksmith”, and left it alone. Thirteen and a half minutes later
it had four objects for a game: a picture, an enlarged icon, a 3D model and a card with a price for each, and a price list
with a quest at the end.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="media/game-assets-dark.svg">
  <img src="media/game-assets-light.svg" width="880" alt="One line became four game objects in 13.5 minutes: 22 steps, six engine starts and no actions by hand. The chat model thought of the objects and wrote their cards, ComfyUI drew the pictures, and four 3D models took almost ten minutes. An anvil, a hammer and a vat came out right; instead of bellows there is a bell.">
</picture>

- [How the run went](#how-the-run-went) · [What went wrong](#what-went-wrong)
- [Build it yourself](#build-it-yourself) · [Add 3D models](#add-3d-models)

## How the run went

One run on an RX 9070 XT with 16 GB, on 30 December 2026. It is an example, not a benchmark.

| | Engine | What it did | Time, with the start of the engine |
|---|---|---|---|
| 1 | Chat model | Thought of four objects and wrote a prompt for each | 22 s |
| 2 | ComfyUI | Drew four pictures | 34 s |
| 3 | Chat model | Looked at each picture and wrote its card | 1 min 18 s |
| 4 | ComfyUI | Enlarged the four pictures | 50 s |
| 5 | 3D engine | Made four 3D models, from 45 seconds to 4.5 minutes each | 9 min 57 s |
| 6 | Chat model | Wrote the price list and the quest | 32 s |

That is 22 steps and six engine starts. These engines do not fit on the card together, so for every change the station
stopped one and started the next. The queue put the steps of one engine in a row: going object by object would have
taken many more starts. I agreed to the engine changes once, when I started the pipeline.

## What went wrong

The third object was to be bellows, the bag that blows air into a forge. The image model drew a bell.

The pipeline had a check for this: the chat model saw every picture and could have it drawn again. But I had told it what
the picture should show, and it found the picture good. Then it wrote a card about the “bell-shaped chamber” that “drives a
steady gust of air”.

So I split the check in two. First the model says what is in the picture, without knowing what should be there. Then it
compares its own words with the task. On the same four pictures it now called the bell a bell and refused it, and accepted the
other three.

If a model checks the work of another one, do not tell it the answer you hope for.

A good check does not make a good picture, though. Later I ran the bellows through the new pipeline. The check refused the
bell and asked for a new picture with a longer description of the shape, and the image model drew a bell again, now with a
nozzle. The card still says “bellows”. Some objects an image model cannot draw, and only you will notice.

## Build it yourself

You need [`verso/ask`, `verso/image` and `verso/upscale`](../apps/station/tools/README.md#models), a chat model that can
read images, and ComfyUI. Save this as `assets.json`; the topic and the number of objects are in the first step.
With three objects it took 3 min 36 s on the same station: 17 steps and four engine starts.

```json
{"name": "Game assets", "max_steps": 100,
 "steps": [
  {"id": "ideas", "tool_id": "verso/ask", "input": {"json": true, "prompt": "Think of 4 different solid objects for a game on the topic «the workshop of a dwarven blacksmith». For each one give a short name and a prompt in English for an image generator: one whole object, centered, stylized game asset, hand-painted textures, plain white background, no text. Answer with one JSON object only: {\"items\": [{\"name\": \"<name>\", \"prompt\": \"<prompt>\"}]}"}},

  {"id": "icon", "template": true, "tool_id": "verso/upscale", "input": {"image": "{{img.file}}"}},
  {"id": "card", "template": true, "tool_id": "verso/ask", "input": {"image": "{{img.file}}", "prompt": "Write a card for this item of a fantasy game: name, type, price in gold, and two sentences that fit the picture. The item is «{{item.name}}»."}},

  {"id": "objects", "foreach": "{{ideas.items}}", "steps": [
    {"id": "img", "tool_id": "verso/image", "input": {"prompt": "{{item.prompt}}"}},
    {"id": "see", "tool_id": "verso/ask", "input": {"image": "{{img.file}}", "prompt": "What object is in this picture? Name it as exactly as you can, then say what makes you sure. If it is cut off or broken, or there are several objects, say so."}},
    {"id": "check", "tool_id": "verso/ask", "plan": true, "input": {"json": true, "prompt": "Someone who did not know the task described a picture: «{{see.answer}}». It was meant to show «{{item.name}}»: {{item.prompt}}. Is it the same kind of object, one and whole? Do not be picky about style. Answer with one JSON object only. If it is good: {\"steps\": [{\"like\": \"icon\"}, {\"like\": \"card\"}]}. If not: {\"steps\": [{\"like\": \"img\", \"input\": {\"prompt\": \"<a better prompt that describes the shape of the object>\"}}, {\"like\": \"icon\"}, {\"like\": \"card\"}]}"}}]},

  {"id": "catalog", "tool_id": "verso/ask", "input": {"prompt": "Write a price list of these items, from cheap to expensive, and a short quest that needs three of them:\n\n{{objects.card.answer}}"}}]}
```

This start allows the station to stop engines that are running, which cuts off their work. Leave out
`--allow-engine-switch`, and the pipeline waits for your permission instead.

```sh
P=$(verso pipelines create assets.json --allow-engine-switch)
verso pipelines wait "$P"
verso pipelines download "$P" -o assets
```

How it works:

- [`foreach`](pipelines.md#the-same-for-every-item) runs its steps for every object of the list.
- `see` describes the picture without knowing the task, and `check` compares. `check` is a
  [plan](pipelines.md#a-step-that-decides-what-is-next): its answer says which steps come next.
- `icon` and `card` are templates. They run only when a plan asks for them, so nothing is made from a refused picture.
- A refused picture is drawn once more and not checked again. The pipeline always comes to an end, but look at the results:
  the folder `img-…` of such an object has both pictures, and the icon and the card are made from the second one.

For more objects, raise `max_steps` too: count seven steps for each, and a few more. If a step fails, the other objects are
finished, and `verso pipelines resume` [goes on from there](pipelines.md#when-a-step-fails).

## Add 3D models

Verso has no official tool for 3D yet. In my run, the 3D engine worked through a tool that I wrote for my station, and so did
the upscaling. [Write such a tool](tools.md), then add it as one more template:

```json
{"id": "mesh", "template": true, "tool_id": "my/3d", "input": {"image": "{{img.file}}"}}
```

In the prompt of `check`, put `{\"like\": \"mesh\"}` next to `{\"like\": \"icon\"}` in both answers.
