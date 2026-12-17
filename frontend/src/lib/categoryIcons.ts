import type { Component } from 'svelte';
import { Activity, Ambulance, Apple, ArrowLeftRight, AudioLines, Baby, Backpack, BadgeDollarSign, Bandage, Banknote, Bath, BedDouble, Beer, Bike, Bird, Blocks, Bone, Book, BookOpen, Briefcase, Building, Bus, Cake, Calculator, Camera, Candy, Car, CarTaxiFront, Carrot, Cat, ChartLine, CircleParking, Clapperboard, ClipboardList, Coffee, Coins, Compass, CookingPot, CreditCard, Croissant, CupSoda, Dices, Dog, Droplet, Dumbbell, EggFried, Eye, FileText, Fish, Flame, FlaskConical, Flower2, Fuel, Gamepad2, Gem, Gift, Glasses, Globe, GraduationCap, Guitar, Hammer, HandCoins, HandHeart, Handshake, HardHat, Headphones, Heart, HeartHandshake, HeartPulse, Hospital, Hotel, House, IceCreamCone, KeyRound, Lamp, Landmark, Languages, Laptop, Library, Lightbulb, Luggage, Mail, Map, Mic, Monitor, Motorbike, Mountain, NotebookPen, Package, Paintbrush, Palette, ParkingMeter, PartyPopper, PawPrint, Pencil, Percent, Phone, PiggyBank, Pill, Pizza, Plane, Plug, Popcorn, Printer, Puzzle, Rabbit, Receipt, Refrigerator, Repeat, Sailboat, Salad, Sandwich, School, Scissors, ShieldCheck, Ship, Shirt, ShoppingBag, ShoppingCart, ShowerHead, Smartphone, Sofa, Sparkles, Sprout, Stethoscope, Store, Syringe, Tag, Tent, Ticket, TrafficCone, TrainFront, TramFront, Trash, Trophy, Truck, Turtle, Tv, Umbrella, Users, Utensils, Wallet, WalletCards, WashingMachine, Wifi, Wine, Wrench, Zap } from '@lucide/svelte';

// Allowlist: category.icon is free text from the API (kebab-case Lucide name), so only these are rendered.
// Keep it equal to ICONS in backend/crates/api/src/routes/categories.rs (tests/category-icons.test.mjs checks it).
export const CATEGORY_ICONS: Record<string, Component> = {
	utensils: Utensils, 'shopping-cart': ShoppingCart, coffee: Coffee, pizza: Pizza,
	beer: Beer, wine: Wine, cake: Cake, apple: Apple,
	'cooking-pot': CookingPot, 'ice-cream-cone': IceCreamCone, sandwich: Sandwich, croissant: Croissant,
	fish: Fish, carrot: Carrot, 'cup-soda': CupSoda, salad: Salad,
	'egg-fried': EggFried, house: House, wifi: Wifi, wrench: Wrench,
	zap: Zap, sofa: Sofa, 'bed-double': BedDouble, lamp: Lamp,
	bath: Bath, 'shower-head': ShowerHead, hammer: Hammer, paintbrush: Paintbrush,
	droplet: Droplet, flame: Flame, trash: Trash, 'key-round': KeyRound,
	'washing-machine': WashingMachine, refrigerator: Refrigerator, plug: Plug, lightbulb: Lightbulb,
	sprout: Sprout, car: Car, bus: Bus, fuel: Fuel,
	'train-front': TrainFront, 'tram-front': TramFront, bike: Bike, motorbike: Motorbike,
	'car-taxi-front': CarTaxiFront, truck: Truck, ship: Ship, 'parking-meter': ParkingMeter,
	'circle-parking': CircleParking, 'traffic-cone': TrafficCone, 'heart-pulse': HeartPulse, pill: Pill,
	stethoscope: Stethoscope, syringe: Syringe, hospital: Hospital, ambulance: Ambulance,
	bandage: Bandage, activity: Activity, glasses: Glasses, eye: Eye,
	scissors: Scissors, clapperboard: Clapperboard, tv: Tv, dumbbell: Dumbbell,
	'audio-lines': AudioLines, 'gamepad-2': Gamepad2, 'book-open': BookOpen, popcorn: Popcorn,
	ticket: Ticket, palette: Palette, camera: Camera, headphones: Headphones,
	guitar: Guitar, trophy: Trophy, 'party-popper': PartyPopper, dices: Dices,
	mic: Mic, 'credit-card': CreditCard, landmark: Landmark, banknote: Banknote,
	wallet: Wallet, 'arrow-left-right': ArrowLeftRight, tag: Tag, 'piggy-bank': PiggyBank,
	receipt: Receipt, percent: Percent, 'hand-coins': HandCoins, coins: Coins,
	'chart-line': ChartLine, calculator: Calculator, 'shield-check': ShieldCheck, 'badge-dollar-sign': BadgeDollarSign,
	'file-text': FileText, repeat: Repeat, 'wallet-cards': WalletCards, briefcase: Briefcase,
	phone: Phone, laptop: Laptop, monitor: Monitor, smartphone: Smartphone,
	printer: Printer, building: Building, store: Store, handshake: Handshake,
	package: Package, 'clipboard-list': ClipboardList, mail: Mail, 'hard-hat': HardHat,
	'graduation-cap': GraduationCap, book: Book, 'notebook-pen': NotebookPen, school: School,
	library: Library, pencil: Pencil, backpack: Backpack, languages: Languages,
	'flask-conical': FlaskConical, baby: Baby, users: Users, shirt: Shirt,
	heart: Heart, 'hand-heart': HandHeart, blocks: Blocks, puzzle: Puzzle,
	'paw-print': PawPrint, dog: Dog, cat: Cat, bone: Bone,
	bird: Bird, rabbit: Rabbit, turtle: Turtle, gift: Gift,
	sparkles: Sparkles, 'flower-2': Flower2, 'heart-handshake': HeartHandshake, candy: Candy,
	'shopping-bag': ShoppingBag, gem: Gem, plane: Plane, hotel: Hotel,
	luggage: Luggage, map: Map, tent: Tent, mountain: Mountain,
	umbrella: Umbrella, globe: Globe, sailboat: Sailboat, compass: Compass
};

/** Picker sections, in display order; the first icons of each are the ones that existed before the picker grew. */
export const ICON_GROUPS = [
	{ id: 'food', icons: ['utensils', 'shopping-cart', 'coffee', 'pizza', 'beer', 'wine', 'cake', 'apple', 'cooking-pot', 'ice-cream-cone', 'sandwich', 'croissant', 'fish', 'carrot', 'cup-soda', 'salad', 'egg-fried'] },
	{ id: 'home', icons: ['house', 'wifi', 'wrench', 'zap', 'sofa', 'bed-double', 'lamp', 'bath', 'shower-head', 'hammer', 'paintbrush', 'droplet', 'flame', 'trash', 'key-round', 'washing-machine', 'refrigerator', 'plug', 'lightbulb', 'sprout'] },
	{ id: 'transport', icons: ['car', 'bus', 'fuel', 'train-front', 'tram-front', 'bike', 'motorbike', 'car-taxi-front', 'truck', 'ship', 'parking-meter', 'circle-parking', 'traffic-cone'] },
	{ id: 'health', icons: ['heart-pulse', 'pill', 'stethoscope', 'syringe', 'hospital', 'ambulance', 'bandage', 'activity', 'glasses', 'eye', 'scissors'] },
	{ id: 'leisure', icons: ['clapperboard', 'tv', 'dumbbell', 'audio-lines', 'gamepad-2', 'book-open', 'popcorn', 'ticket', 'palette', 'camera', 'headphones', 'guitar', 'trophy', 'party-popper', 'dices', 'mic'] },
	{ id: 'finance', icons: ['credit-card', 'landmark', 'banknote', 'wallet', 'arrow-left-right', 'tag', 'piggy-bank', 'receipt', 'percent', 'hand-coins', 'coins', 'chart-line', 'calculator', 'shield-check', 'badge-dollar-sign', 'file-text', 'repeat', 'wallet-cards'] },
	{ id: 'work', icons: ['briefcase', 'phone', 'laptop', 'monitor', 'smartphone', 'printer', 'building', 'store', 'handshake', 'package', 'clipboard-list', 'mail', 'hard-hat'] },
	{ id: 'education', icons: ['graduation-cap', 'book', 'notebook-pen', 'school', 'library', 'pencil', 'backpack', 'languages', 'flask-conical'] },
	{ id: 'family', icons: ['baby', 'users', 'shirt', 'heart', 'hand-heart', 'blocks', 'puzzle'] },
	{ id: 'pets', icons: ['paw-print', 'dog', 'cat', 'bone', 'bird', 'rabbit', 'turtle'] },
	{ id: 'gifts', icons: ['gift', 'sparkles', 'flower-2', 'heart-handshake', 'candy', 'shopping-bag', 'gem'] },
	{ id: 'travel', icons: ['plane', 'hotel', 'luggage', 'map', 'tent', 'mountain', 'umbrella', 'globe', 'sailboat', 'compass'] }
] as const;

export const iconFor = (name: string | null | undefined): Component => (name && Object.hasOwn(CATEGORY_ICONS, name) && CATEGORY_ICONS[name]) || Tag;
