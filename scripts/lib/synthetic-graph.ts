// A synthetic graph for the semantic-search measurements (#790): about 2,000 pages and 20,000 to 50,000 blocks,
// shaped like an outliner (journals, deep and shallow pages, long paragraphs, tags, links, tasks, properties),
// every name and sentence made up from word pools in this file (BR-0001). Nothing is copied from any graph.
//
// The same seed always gives the same graph, byte for byte. The hand-written needle pages
// (`tests/data/semantic-eval/synthetic-needles.json`) are planted among the generated ones, and the eval cases
// (`synthetic-cases.json`) point at them. The generated text must never repeat a needle's identifier or sentence;
// `tests/guards/semantic-eval.test.ts` checks that against the graph this file makes.
import {
  type Corpus,
  type CorpusBlock,
  type CorpusPage,
  type NeedleBlock,
  type NeedleFile,
  type NeedlePage,
  uuidOf
} from './semantic-corpus.js';

export const DEFAULT_SEED = 790;
export const DEFAULT_PAGES = 2000;

export interface GraphOptions {
  seed: number;
  /** Pages in all, journals and needle pages included. */
  pages: number;
  /** The journal days of 2025 that get a page (the needle journal days are always there). */
  journalDays: number;
}

export const DEFAULT_OPTIONS: GraphOptions = { seed: DEFAULT_SEED, pages: DEFAULT_PAGES, journalDays: 330 };

/** mulberry32: a small seeded generator, the same on every machine. */
export class Rng {
  private state: number;

  constructor(seed: number) {
    this.state = seed >>> 0;
  }

  next(): number {
    this.state = (this.state + 0x6d2b79f5) >>> 0;
    let t = this.state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }

  int(low: number, high: number): number {
    return low + Math.floor(this.next() * (high - low + 1));
  }

  pick<T>(items: readonly T[]): T {
    return items[Math.floor(this.next() * items.length)];
  }

  chance(p: number): boolean {
    return this.next() < p;
  }

  shuffle<T>(items: readonly T[]): T[] {
    const out = [...items];
    for (let i = out.length - 1; i > 0; i -= 1) {
      const j = Math.floor(this.next() * (i + 1));
      [out[i], out[j]] = [out[j], out[i]];
    }
    return out;
  }
}

const words = (text: string): string[] => text.trim().split(/\s*,\s*/);

// ---- shared pools ----

const SHARED: Record<string, string[]> = {
  n: words('2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 14, 15, 18, 20, 24, 30, 36, 40, 45, 60'),
  dur: words('ten minutes, twenty minutes, half an hour, forty minutes, an hour, ninety minutes, two hours, a few minutes, about a week, three days, two weeks'),
  weekday: words('Monday, Tuesday, Wednesday, Thursday, Friday, Saturday, Sunday'),
  month: words('January, February, March, April, May, June, July, August, September, October, November, December'),
  person: words(
    'Alice, Bob, Carol, Dmitri, Esme, Farid, Greta, Hana, Ilya, Jonas, Katya, Leila, Marco, Nadia, Oskar, Priya, Quinn, Rosa, Soren, Tilda, Umar, Vera, Wen, Xavier, Yara, Zane, Abebe, Bianca, Cyrus, Dalia'
  ),
  place: words(
    'the Linden Park, the old harbour, Fennel Market, the canal path, the east ridge, the library annex, Cobble Street, the riverside track, the community hall, Marrow Lane, the quarry lake, the station square'
  ),
  adj: words('solid, shaky, promising, tiring, surprisingly easy, slower than hoped, a bit rough, better than last time, fine, worth repeating'),
  amount: words('18, 25, 40, 64, 85, 120, 150, 210, 330, 480, 75, 36, 99, 54'),
  room: words('kitchen, hallway, study, bedroom, garage, attic, pantry, balcony, cellar, living room'),
  code: words('a quick check, a second pass, a longer look, a dry run, a rough draft'),
  month3: words('Jan, Feb, Mar, Apr, May, Jun, Jul, Aug, Sep, Oct, Nov, Dec')
};

interface Domain {
  name: string;
  tags: string[];
  /** Page title stems, combined with a suffix. */
  topics: string[];
  suffixes: string[];
  pools: Record<string, string[]>;
  /** One-line sentences with `{slot}` placeholders. */
  lines: string[];
  /** Longer notes: a few sentences each, for the long-form pages. */
  paragraphs: string[];
  /** Section headings of an outline page. */
  sections: string[];
}

const DOMAINS: Domain[] = [
  {
    name: 'garden',
    tags: ['garden', 'plants', 'outdoors'],
    topics: words('tomato bed, herb spiral, bean trellis, rose border, orchard rows, raised beds, greenhouse shelf, seed tray, compost corner, lavender hedge, pumpkin patch, berry cage'),
    suffixes: words('notes, log, plan, checklist, season diary, ideas'),
    pools: {
      plant: words('tomatoes, basil, runner beans, squash, kale, radishes, carrots, roses, lavender, rhubarb, strawberries, sunflowers, onions, mint, chard'),
      pest: words('aphids, slugs, whitefly, leaf miners, snails, caterpillars, mildew, spider mites'),
      remedy: words('soapy water, a copper band, neem oil, a strong jet of water, garlic spray, beer traps'),
      amend: words('lime, composted bark, bone meal, leaf mould, sulphur chips, sand, worm castings'),
      ph: words('5.8, 6.2, 6.5, 6.9, 7.1, 7.4'),
      support: words('bamboo cane, wire frame, second wire, obelisk, fence panel, string line'),
      depth: words('a finger joint, two centimetres, one centimetre, half a thumb, three centimetres')
    },
    lines: [
      'Watered the {plant} for {dur} in the early evening',
      'Pruned the {plant} and tied the new growth to the {support}',
      'Spotted {pest} on the {plant}; tried {remedy}',
      'Sowed {plant} {depth} deep along the south fence',
      'Soil test came back at pH {ph}, so I added {amend}',
      'Harvested {n} {plant} before the rain on {weekday}',
      'The {plant} look {adj} this week',
      'Moved the {plant} nearer the {support} to get more light',
      'Mulch needs topping up around the {plant} by {month}',
      'Thinned the {plant} to one every {n} centimetres'
    ],
    paragraphs: [
      'The beds on the west side drain slowly after rain, so the {plant} sit in damp soil for days. Raising the frame by {n} centimetres and adding {amend} should help. I will check the {plant} again in {dur}.',
      'Spent {dur} clearing the old stems. Found {pest} under the leaves of the {plant}, probably from the neighbouring bed. Used {remedy} and will look again on {weekday}. The {plant} themselves are {adj}.'
    ],
    sections: words('Sowing, Watering, Pests, Feeding, Harvest, Tools, Next season, Layout')
  },
  {
    name: 'cooking',
    tags: ['food', 'recipes', 'kitchen'],
    topics: words('weeknight dinners, bread baking, soup ideas, pasta nights, sunday roast, breakfast ideas, pickles and ferments, dessert tests, lunch boxes, grill recipes, pizza dough, sauces'),
    suffixes: words('notes, ideas, tests, log, favourites, shopping'),
    pools: {
      dish: words('lentil stew, mushroom pasta, roast cauliflower, pumpkin soup, fish pie, shakshuka, banana bread, miso aubergine, barley risotto, bean chilli, potato gratin, apple crumble'),
      ingredient: words('garlic, smoked paprika, red onion, tahini, fennel seeds, chickpeas, spinach, orzo, lemon zest, ginger, coconut milk, black pepper, parsley, walnuts, honey'),
      seasoning: words('salt, acid, heat, sweetness, herbs, pepper, umami'),
      temp: words('160, 180, 190, 200, 220')
    },
    lines: [
      'Tried the {dish}: {n} cloves of {ingredient}, simmered for {dur}',
      'The {dish} needs more {seasoning} next time',
      'Swap the {ingredient} for {ingredient} to see if it is {adj}',
      'Oven at {temp} degrees for {dur}, then rest',
      'Made {dish} for {person} and {person}; they said it was {adj}',
      'Bought {ingredient} and {ingredient} at {place}',
      'Leftover {dish} froze well for {dur}',
      'Want to try {dish} with {ingredient} on {weekday}',
      'The sauce split, whisked in a spoon of cold water and it came back'
    ],
    paragraphs: [
      'Cooked the {dish} again. This time the {ingredient} went in earlier and the {ingredient} at the end. The texture was {adj}, though it could use more {seasoning}. Total time was about {dur}.',
      'A note for later: when the {dish} is cooking, keep the lid half on so the liquid reduces. The {ingredient} should be cut the same size as the {ingredient}. {person} suggested finishing with {ingredient}.'
    ],
    sections: words('Ingredients, Method, Variations, Timing, Shopping, Notes from last time, Pairings, Storage')
  },
  {
    name: 'fitness',
    tags: ['fitness', 'health', 'training'],
    topics: words('running plan, cycling routes, strength routine, yoga sequence, swim sets, stretching, mobility work, hill repeats, recovery week, gym log, rowing machine, stair climbs'),
    suffixes: words('log, plan, notes, tracker, week review'),
    pools: {
      km: words('5, 8, 10, 12, 15, 21, 30, 42'),
      part: words('left knee, right shoulder, lower back, hamstrings, ankles, hips, neck, forearms'),
      session: words('tempo run, long ride, interval set, easy jog, hill session, swim drill, kettlebell circuit, mobility flow'),
      gear: words('new shoes, the old helmet, the heart rate strap, the light jacket, the gloves, the water bottle')
    },
    lines: [
      'Did the {session}, {km} km along {place}',
      '{n} rounds of {dur} hard with {dur} easy between',
      'Sore {part} after the {session}; stretched for {dur}',
      '{gear} feel {adj}',
      'Heart rate stayed steady for the {session}, which felt {adj}',
      'Skipped {weekday} because of the weather, moved it to {weekday}',
      'Goal for {month}: {km} km in one go',
      'Rested the {part} and kept the {session} short'
    ],
    paragraphs: [
      'This week had {n} sessions. The {session} on {weekday} was {adj}, and the {part} held up. Next week I will drop one {session} and add {dur} of mobility work, then see how the {part} responds.',
      'Notes after the {session}: pace was even for the first {km} km and faded afterwards. Maybe start slower. {person} recommended trying {gear} before {month}.'
    ],
    sections: words('This week, Targets, Injuries, Gear, Routes, Warm-up, Cool-down, Review')
  },
  {
    name: 'stargazing',
    tags: ['hobby', 'astronomy', 'photography'],
    topics: words('moon phases, deep sky targets, camera settings, lens wishlist, eclipse planning, planet watching, dark sky sites, astrophotography stack, meteor showers, field notes'),
    suffixes: words('notes, log, checklist, targets'),
    pools: {
      object: words('Jupiter, Saturn, the Orion nebula, the Pleiades, the Andromeda galaxy, the crescent moon, Mars, the Ring nebula, a bright comet, the double cluster'),
      instrument: words('the refractor, the small reflector, the binoculars, the wide lens, the tracking mount'),
      mag: words('30, 50, 80, 120, 200'),
      iso: words('800, 1600, 3200, 6400')
    },
    lines: [
      'Saw {object} through {instrument} at {mag}x',
      'Clouds rolled in and ended the {object} session after {dur}',
      'Stacked {n} frames of {object} at ISO {iso}',
      'Sky was {adj} tonight, drove to {place}',
      'Need a better way to keep {instrument} from fogging',
      'Planning to catch {object} on {weekday} if it clears',
      'Edited {n} photos from the trip to {place}'
    ],
    paragraphs: [
      'Set up {instrument} at {place} around dusk. {object} was visible by {n} pm, and the view at {mag}x was {adj}. Dew became a problem after {dur}, so I packed up early.',
      'Test of camera settings: ISO {iso}, {n} second exposures, stacked {n} frames. The result on {object} was {adj}. Next time try a shorter exposure and more frames.'
    ],
    sections: words('Setup, Targets, Conditions, Results, Gear, Next time')
  },
  {
    name: 'finance',
    tags: ['money', 'budget', 'admin'],
    topics: words('monthly budget, subscriptions, savings goals, utility bills, insurance renewals, gift budget, car costs, tax folder, travel fund, receipts to file'),
    suffixes: words('tracker, notes, summary, to do'),
    pools: {
      bill: words('electricity, water, broadband, phone plan, council fee, streaming service, gym membership, car service, dental plan'),
      account: words('savings account, holiday pot, emergency fund, joint account, the pension pot'),
      provider: words('Corvin Energy, Pellam Telecom, Northgate Water, Aster Mutual, Brightline Broadband, Oakhurst Bank')
    },
    lines: [
      'Paid {amount} dollars for {bill}',
      'Moved {amount} to the {account}',
      'Compared {n} quotes for {bill}; cheapest was {provider} at {amount}',
      '{bill} renews on {month} {n}',
      'Called {provider} about the {bill}, on hold for {dur}',
      'The {bill} went up by {n} percent this {month}',
      'Check the {account} balance on {weekday}',
      'Filed the receipt for {bill}'
    ],
    paragraphs: [
      'Went through the statements for {month}. The {bill} was {amount} dollars, a bit higher than {month}. {provider} said the price rises after {n} months. I will compare again in {dur}.',
      'Plan for the {account}: set aside {amount} dollars on the first of each month, review in {month}. {person} suggested rounding up to {amount}.'
    ],
    sections: words('This month, Bills, Savings, To cancel, To compare, Receipts, Questions')
  },
  {
    name: 'languages',
    tags: ['learning', 'languages'],
    topics: words('italian vocabulary, japanese kana, german cases, portuguese listening, korean particles, mandarin tones, vocabulary decks, reading list in italian, pronunciation drills, grammar questions'),
    suffixes: words('notes, practice, flashcards, log'),
    pools: {
      topic: words('food, travel, the weather, family, work, directions, shopping, health, hobbies, the news'),
      tense: words('past perfect, the conditional, future tense, relative clauses, the passive, reported speech, numbers over a hundred'),
      pct: words('40, 55, 60, 70, 80, 90')
    },
    lines: [
      'Learned {n} new words about {topic}',
      'Practised {tense} with {person} for {dur}',
      'Listened to a podcast on {topic}; understood about {pct} percent',
      'Flashcards: {n} due, {n} new, ended with {pct} percent correct',
      'Mixed up {tense} again, write three more examples',
      'Wrote a short paragraph about {topic} and had {person} check it',
      'Read a news piece on {topic}; looked up {n} words'
    ],
    paragraphs: [
      'Session of {dur} on {topic}. The words came back slowly at first but by the end I could describe {topic} in {n} sentences. The hard part remains {tense}.',
      'A note on {tense}: the rule is simple but the exceptions are many. {person} gave a trick, and I wrote {n} examples about {topic}. Review them on {weekday}.'
    ],
    sections: words('Vocabulary, Grammar, Listening, Speaking, Questions, Review plan')
  },
  {
    name: 'workshop',
    tags: ['diy', 'repairs', 'home'],
    topics: words('shed shelving, garden gate, kitchen drawers, bike stand, picture rails, loft insulation, bathroom grout, toolbox inventory, paint colours, door hinges, window seals'),
    suffixes: words('project, notes, measurements, to do, shopping'),
    pools: {
      part: words('hinge, drawer runner, shelf bracket, door frame, skirting board, window latch, cabinet door, handle, gate post, bench top'),
      grit: words('60, 80, 120, 180, 240'),
      hardware: words('wood screws, wall plugs, brackets, cable ties, sandpaper sheets, tile spacers, hinges, brass handles'),
      finish: words('matt varnish, linseed oil, white primer, wax, satin paint')
    },
    lines: [
      'Sanded the {part} with {grit} grit',
      'Measured the {part} twice: {amount} mm',
      'Replaced the {part} in the {room}',
      'Bought {n} {hardware} at the hardware store',
      'Applied {finish}; second coat after {dur}',
      'The {part} sticks in damp weather, planed a little off',
      'Need {n} more {hardware} before {weekday}',
      'Borrowed the drill from {person}'
    ],
    paragraphs: [
      'Worked on the {part} in the {room} for {dur}. Sanding to {grit} grit took longer than planned. Applied {finish} and left it to dry. The result is {adj}.',
      'Shopping and plan: {n} {hardware}, one tin of {finish}, and a new blade. {person} offered the loan of a clamp. Start on {weekday} if the weather holds.'
    ],
    sections: words('Measurements, Materials, Steps, Problems, Finish, Done')
  },
  {
    name: 'travel',
    tags: ['travel', 'planning'],
    topics: words('lisbon weekend, mountain cabin trip, coastal road trip, city break ideas, packing list, train routes, island hopping, winter market visit, museum list, family reunion trip'),
    suffixes: words('plan, notes, itinerary, ideas, packing'),
    pools: {
      city: words('Porto, Graz, Ghent, Turin, Bergen, Valencia, Kraków, Tallinn, Split, Ljubljana, Seville, Lyon'),
      landmark: words('the old cathedral, the river walk, the covered market, the hill fortress, the harbour lighthouse, the botanical garden, the tile museum'),
      transport: words('the night train, a rental car, the regional bus, the ferry, a shared shuttle')
    },
    lines: [
      'Looked at flights to {city} for {month}, around {amount} dollars',
      'A hotel in {city} costs about {amount} per night',
      'Day {n}: visit {landmark}, then lunch near {place}',
      'Take {transport} from {city} to {city}, about {dur}',
      'Book {landmark} tickets online before {weekday}',
      'Packing: layers, walking shoes, an adapter, {n} pairs of socks',
      '{person} recommends {landmark} early in the morning'
    ],
    paragraphs: [
      'Plan for {city}: arrive on {weekday}, drop bags, walk to {landmark}. Dinner somewhere near {place}. The next day take {transport} to {city}, which takes {dur}. Budget about {amount} dollars a day.',
      'Compared {city} and {city} for {month}. {city} is cheaper but {city} has {landmark}. {person} has been and says it is {adj}.'
    ],
    sections: words('Flights, Lodging, Itinerary, Food, Getting around, Packing, Budget')
  },
  {
    name: 'pets',
    tags: ['pets', 'animals'],
    topics: words('dog walks, cat health, aquarium upkeep, hamster habitat, bird feeder, pet sitter list, grooming schedule, training tricks, vet visits, rabbit hutch'),
    suffixes: words('log, notes, schedule, reminders'),
    pools: {
      pet: words('Biscuit, Pepper, Mochi, Juniper, Waffles, Olive, Comet, Tango, Pixel, Bramble'),
      food: words('the grain-free kibble, the salmon pouches, the dental chews, fresh carrots, the wet food, the senior formula'),
      trick: words('sit and stay, roll over, a recall whistle, leave it, paw, a quiet command')
    },
    lines: [
      'Walked {pet} for {dur} around {place}',
      '{pet} refused {food} but ate it after {dur}',
      'Vet visit booked for {month} {n}',
      'Practised {trick} with {pet}, {adj}',
      'Ordered {n} bags of {food}',
      '{pet} slept through the thunder on {weekday}',
      'Brushed {pet} for {dur}'
    ],
    paragraphs: [
      'Morning with {pet}: a walk of {dur} to {place}, then breakfast with {food}. Practised {trick} for {n} rounds and it went {adj}. {person} will look after {pet} on {weekday}.',
      'Notes for the sitter: {pet} gets {food} twice a day, a walk after dinner, and likes {trick}. Call {person} if anything seems off.'
    ],
    sections: words('Feeding, Walks, Health, Training, Supplies, Sitter notes')
  },
  {
    name: 'reading',
    tags: ['books', 'reading', 'notes'],
    topics: words('history shelf, novel recommendations, science reading, essays to finish, audio books, poetry corner, biographies, reading goals, library holds, book club picks'),
    suffixes: words('notes, list, reviews, highlights'),
    pools: {
      book: words('The Lantern Year, A Field Guide to Quiet, Maps of the Low Country, The Weaver of Tides, Seven Rivers West, The Cartographer Waltz, Letters from the Orchard, Ledger of Small Wonders'),
      idea: words(
        'habits compound slowly, cities grow along trade routes, a good argument names its strongest objection, slow reading beats skimming, small experiments beat big plans, memory needs retrieval not repetition, borders follow rivers and then politics'
      )
    },
    lines: [
      'Finished chapter {n} of {book}: {idea}',
      'Quote to keep from {book}: "{idea}"',
      'Want to read {book} next, {person} lent it',
      'Library hold on {book} ready on {weekday}',
      'Abandoned {book} after {n} pages, it was {adj}',
      'Book club on {weekday}: {book}, bring one question',
      'The argument in {book} is that {idea}'
    ],
    paragraphs: [
      'Read for {dur} tonight. {book} makes the case that {idea}. I am not sure I agree, but chapter {n} was {adj}. {person} thinks the second half is better.',
      'Reading goals for {month}: finish {book}, start the next, and write one page of notes per book. The note on {book}: {idea}.'
    ],
    sections: words('Currently reading, Next up, Highlights, Questions, Quotes, Reviews')
  },
  {
    name: 'software',
    tags: ['code', 'projects', 'dev'],
    topics: words('recipe app, budget tool, log parser, static site, chat bot sandbox, plugin experiments, dotfiles, home server, backup scripts, kanban widget, calendar sync'),
    suffixes: words('notes, backlog, design, bugs, changelog'),
    pools: {
      module: words('parser, scheduler, importer, cache layer, auth module, theme loader, search box, exporter, retry queue, settings page'),
      pattern: words('a small state machine, a queue, memoization, an event log, dependency injection, a plain function, a lookup table'),
      symptom: words('a blank screen, a duplicate entry, a timeout, an off by one error, a stale cache, a crash on empty input'),
      trigger: words('the list is empty, the file is larger than 5 MB, two tabs are open, the clock changes, the network drops'),
      ver: words('0.3.1, 0.4.0, 0.4.2, 1.0.0-rc1, 0.9.7, 2.1.0'),
      env: words('staging, preview, local, test')
    },
    lines: [
      'Refactored the {module} to use {pattern}',
      'Bug: {symptom} when {trigger}',
      'Deployed version {ver} to the {env} environment',
      'TODO write tests for the {module}',
      'Profiled the {module}: {n} ms down to {n} ms',
      'Idea: let {person} try the {module} and report back',
      'Read about {pattern} and it may fit the {module}',
      'Fixed {symptom} in the {module}'
    ],
    paragraphs: [
      'Spent {dur} on the {module}. It had {symptom} whenever {trigger}, and the cause was in how the {module} used {pattern}. After the fix the profile showed {n} ms. Shipped {ver} to {env}.',
      'Design note for the {module}: use {pattern} so the {module} stays testable. Open question: what happens when {trigger}? {person} suggested a fallback.'
    ],
    sections: words('Backlog, In progress, Bugs, Design, Releases, Ideas')
  },
  {
    name: 'meetings',
    tags: ['work', 'meetings', 'team'],
    topics: words('weekly sync, planning session, retro, one to one, design review, roadmap workshop, onboarding session, vendor call, quarterly goals, hiring debrief'),
    suffixes: words('notes, agenda, actions, minutes'),
    pools: {
      feature: words('the export button, offline sync, the new dashboard, bulk edit, saved filters, single sign-on, the audit trail, dark mode, the import wizard'),
      doc: words('design note, test plan, rollout plan, one pager, status update, budget request'),
      good: words('fast reviews, clear owners, a quiet release, steady pairing, good demos'),
      bad: words('slow handoffs, unclear scope, flaky tests, late specs, too many meetings')
    },
    lines: [
      'Standup: {person} is blocked on {feature}',
      'Decision: ship {feature} in sprint {n}',
      'Action item: {person} to draft the {doc} by {weekday}',
      'Retro went well: {good}; needs work: {bad}',
      '{person} raised a concern about {feature}',
      'Parked {feature} until {month}',
      'Next sync moved to {weekday}',
      'Agreed that {person} owns the {doc}'
    ],
    paragraphs: [
      'Meeting of {dur} with {person} and {person}. We went through {feature} and agreed to ship it in sprint {n}. {person} will write the {doc} by {weekday}. Open risk: {bad}.',
      'Retro summary: {good} worked well. Problems: {bad}. For next time {person} suggested a shorter agenda and a clearer owner for {feature}.'
    ],
    sections: words('Agenda, Decisions, Actions, Risks, Parking lot, Follow ups')
  },
  {
    name: 'music',
    tags: ['music', 'practice'],
    topics: words('guitar practice, piano pieces, choir parts, ukulele songs, drum rudiments, home recording, scales and arpeggios, song ideas, gig prep, ear training'),
    suffixes: words('log, notes, repertoire, plan'),
    pools: {
      piece: words('the slow waltz, the blues in E, a lullaby arrangement, the jig, the nocturne, a folk ballad, the minor étude'),
      bpm: words('60, 72, 84, 96, 108, 120'),
      chord: words('F sharp minor, B flat major, the suspended fourth, a dominant seventh, the open G shape')
    },
    lines: [
      'Practised {piece} at {bpm} bpm for {dur}',
      'The {chord} change is still {adj}',
      'Recorded {piece} and listened back with {person}',
      'Metronome up to {bpm} bpm for the second half of {piece}',
      'Warm-up: scales for {dur}, then {piece}',
      'Songwriting: a chorus built on {chord}',
      'Gig on {weekday}: {n} songs, starting with {piece}'
    ],
    paragraphs: [
      'Practice session of {dur}. Started with scales, then {piece} at {bpm} bpm. The {chord} change is {adj}. Plan to raise the tempo by {n} bpm next week.',
      'Idea for a new song: start from {chord} and keep the rhythm of {piece}. Showed {person} the sketch; the response was {adj}.'
    ],
    sections: words('Warm-up, Repertoire, Technique, Recording, Ideas, Gigs')
  },
  {
    name: 'household',
    tags: ['home', 'chores', 'errands'],
    topics: words('weekend chores, shopping lists, appliance manuals, cleaning rota, moving boxes, seasonal checklist, guest room prep, laundry routine, spare keys, recycling days'),
    suffixes: words('list, notes, reminders, rota'),
    pools: {
      item: words('light bulbs, oat milk, batteries, rice, laundry pods, tape, candles, coffee filters, bin liners, lemons, stamps, olive oil'),
      appliance: words('dishwasher, washing machine, oven, kettle, vacuum, dryer, fridge, boiler'),
      service: words('the plumber, the electrician, the landlord, the council, the courier, the window cleaner')
    },
    lines: [
      'Shopping: {item}, {item}, {item}',
      'Called {service} about the {appliance}',
      'Cleaned the {room} and the {appliance}',
      'The {appliance} is making a noise again, {adj}',
      'Reminder: put the bins out on {weekday}',
      'Ordered {item} online, arrives {weekday}',
      'Asked {person} to water the plants while away for {dur}'
    ],
    paragraphs: [
      'Chores for the weekend: clean the {room}, defrost the {appliance}, call {service}. Shopping: {item}, {item}, {item}. Finish before {weekday} when {person} visits.',
      'The {appliance} needs attention. {service} said it would take {dur} and cost about {amount} dollars. Decide by {weekday}.'
    ],
    sections: words('This weekend, Shopping, Calls, Repairs, Reminders, Someday')
  }
];

const PAGE_SUFFIX_LINKS = ['see also', 'related', 'follow up in', 'compare with', 'continues in'];

function fill(template: string, domain: Domain, rng: Rng): string {
  return template.replace(/\{(\w+)\}/g, (_, slot: string) => {
    const pool = domain.pools[slot] ?? SHARED[slot];
    if (!pool) throw new Error(`no pool for {${slot}} in ${domain.name}`);
    return rng.pick(pool);
  });
}

interface Pending {
  content: string;
  children: Pending[];
}

class PageBuilder {
  constructor(
    private readonly rng: Rng,
    private readonly domain: Domain,
    private readonly linkTargets: () => string
  ) {}

  line(): string {
    const { rng, domain } = this;
    let text = fill(rng.pick(domain.lines), domain, rng);
    const roll = rng.next();
    if (roll < 0.1) text = `TODO ${text}`;
    else if (roll < 0.16) text = `DONE ${text}`;
    else if (roll < 0.2) text = `${text} #${rng.pick(domain.tags)}`;
    if (rng.chance(0.12)) text = `${text}, ${rng.pick(PAGE_SUFFIX_LINKS)} [[${this.linkTargets()}]]`;
    // A reference with five digits, a shape no needle uses (needles have four), so a needle's identifier is never a noise token.
    if (rng.chance(0.03)) text = `${text} (ref ${rng.pick(['QRT', 'ZLM', 'HVN', 'PDK'])}-${rng.int(10000, 99999)})`;
    return text;
  }

  paragraph(): string {
    const { rng, domain } = this;
    const count = rng.int(2, 5);
    const parts: string[] = [];
    for (let i = 0; i < count; i += 1) parts.push(fill(rng.pick(domain.paragraphs), domain, rng));
    return parts.join('\n\n');
  }

  shallow(): Pending[] {
    const count = this.rng.int(5, 11);
    return Array.from({ length: count }, () => ({ content: this.line(), children: [] }));
  }

  medium(): Pending[] {
    const sections = this.rng.shuffle(this.domain.sections).slice(0, this.rng.int(3, 5));
    return sections.map((heading) => ({
      content: heading,
      children: Array.from({ length: this.rng.int(2, 6) }, () => ({ content: this.line(), children: [] }))
    }));
  }

  deep(): Pending[] {
    const sections = this.rng.shuffle(this.domain.sections).slice(0, this.rng.int(2, 3));
    const grow = (depth: number): Pending[] => {
      const count = depth === 0 ? this.rng.int(2, 3) : this.rng.int(1, 3);
      return Array.from({ length: count }, () => {
        const branch = depth < 4 && this.rng.chance(depth < 2 ? 0.6 : 0.3);
        return { content: this.line(), children: branch ? grow(depth + 1) : [] };
      });
    };
    return sections.map((heading) => ({ content: heading, children: grow(0) }));
  }

  longForm(): Pending[] {
    const count = this.rng.int(3, 7);
    const blocks: Pending[] = [];
    for (let i = 0; i < count; i += 1) {
      blocks.push({ content: this.rng.chance(0.7) ? this.paragraph() : this.line(), children: [] });
    }
    return blocks;
  }
}

function withIds(pending: Pending[], page: number, next: { n: number }): CorpusBlock[] {
  return pending.map((block) => {
    next.n += 1;
    const uuid = uuidOf(page, next.n);
    return { uuid, content: block.content, children: withIds(block.children, page, next) };
  });
}

function needleBlocks(blocks: NeedleBlock[]): Pending[] {
  return blocks.map((block) => ({ content: block.content, children: needleBlocks(block.children) }));
}

const MONTH3 = SHARED.month3;

function ordinal(day: number): string {
  const tens = day % 100;
  if (tens >= 11 && tens <= 13) return `${day}th`;
  return `${day}${['th', 'st', 'nd', 'rd'][day % 10] ?? 'th'}`;
}

function journalName(month: number, day: number): string {
  return `${MONTH3[month]} ${ordinal(day)}, 2025`;
}

const DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/** The graph: noise pages plus the needle pages, in an order the seed fixes. */
export function generateGraph(needles: NeedleFile, options: GraphOptions = DEFAULT_OPTIONS): Corpus {
  const rng = new Rng(options.seed);
  const needleNames = new Set(needles.pages.map((page) => page.name));
  const needleJournals = needles.pages.filter((page) => page.journal);
  const topicNeedles = needles.pages.filter((page) => !page.journal);

  // Journal days: every day of 2025 in a seeded order, the needle days always in, up to `journalDays` of them.
  const days: { month: number; day: number }[] = [];
  for (let month = 0; month < 12; month += 1) for (let day = 1; day <= DAYS_IN_MONTH[month]; day += 1) days.push({ month, day });
  const wanted = new Set(needleJournals.map((page) => page.name));
  const chosen: { month: number; day: number; name: string }[] = [];
  for (const entry of rng.shuffle(days)) {
    const name = journalName(entry.month, entry.day);
    if (wanted.has(name)) continue;
    if (chosen.length + needleJournals.length >= options.journalDays) break;
    chosen.push({ ...entry, name });
  }

  const topicCount = options.pages - chosen.length - needleJournals.length - topicNeedles.length;
  if (topicCount < 1) throw new Error('--pages is too small for the needles and the journal days');

  // Titles first, so a block can link to a page that exists.
  const used = new Set<string>(needleNames);
  const titles: { title: string; domain: Domain }[] = [];
  let guard = 0;
  while (titles.length < topicCount) {
    guard += 1;
    const domain = DOMAINS[titles.length % DOMAINS.length];
    const stem = rng.pick(domain.topics);
    const suffix = rng.pick(domain.suffixes);
    let title = `${stem} ${suffix}`;
    if (used.has(title)) title = `${title} ${rng.int(2, 40)}`;
    if (used.has(title) && guard < topicCount * 20) continue;
    if (used.has(title)) title = `${title} ${titles.length}`;
    used.add(title);
    titles.push({ title, domain });
  }
  const anyTitle = (): string => titles[rng.int(0, titles.length - 1)].title;

  const built: CorpusPage[] = [];
  const add = (name: string, journal: boolean, pending: Pending[]): void => {
    const index = built.length + 1;
    built.push({ uuid: uuidOf(index, 0), name, journal, blocks: withIds(pending, index, { n: 0 }) });
  };

  for (const { title, domain } of titles) {
    const builder = new PageBuilder(rng, domain, anyTitle);
    const roll = rng.next();
    let blocks: Pending[];
    if (roll < 0.4) blocks = builder.shallow();
    else if (roll < 0.7) blocks = builder.medium();
    else if (roll < 0.85) blocks = builder.deep();
    else blocks = builder.longForm();
    const intro: Pending = { content: `${title}: ${fill(rng.pick(domain.lines), domain, rng)}`, children: [] };
    const props = rng.chance(0.3) ? [{ content: `type:: ${rng.pick(['project', 'reference', 'log', 'idea'])}\nstatus:: ${rng.pick(['active', 'paused', 'done'])}`, children: [] }] : [];
    add(title, false, [...props, intro, ...blocks]);
  }

  for (const entry of chosen) {
    const count = rng.int(4, 11);
    const blocks: Pending[] = [];
    for (let i = 0; i < count; i += 1) {
      const domain = rng.pick(DOMAINS);
      const builder = new PageBuilder(rng, domain, anyTitle);
      let text = builder.line();
      if (rng.chance(0.35)) text = `${text} [[${titles[rng.int(0, titles.length - 1)].title}]]`;
      const children: Pending[] = rng.chance(0.25) ? [{ content: builder.line(), children: [] }] : [];
      blocks.push({ content: text, children });
    }
    add(entry.name, true, blocks);
  }

  for (const page of [...topicNeedles, ...needleJournals]) add(page.name, page.journal, needleBlocks(page.blocks));

  // Shuffle the page order so that needles are not at the end, then number the uuids by the final position.
  const shuffled = rng.shuffle(built);
  const pages = shuffled.map((page, i) => relabel(page, i + 1));
  return { version: 1, name: 'synthetic', pages };
}

function relabel(page: CorpusPage, index: number): CorpusPage {
  let n = 0;
  const walk = (blocks: CorpusBlock[]): CorpusBlock[] =>
    blocks.map((block) => {
      n += 1;
      return { uuid: uuidOf(index, n), content: block.content, children: walk(block.children) };
    });
  return { uuid: uuidOf(index, 0), name: page.name, journal: page.journal, blocks: walk(page.blocks) };
}

export type { NeedlePage };
