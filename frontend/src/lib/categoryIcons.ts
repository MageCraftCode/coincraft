import type { Component } from 'svelte';
import { ArrowLeftRight, Baby, Banknote, Briefcase, Bus, Car, Clapperboard, Coffee, CreditCard, Dumbbell, Fuel, Gift, GraduationCap, HeartPulse, House, Landmark, PawPrint, Phone, Pill, Plane, Shirt, ShoppingCart, Sparkles, Tag, Tv, Users, Utensils, Wallet, Wifi, Wrench, Zap } from '@lucide/svelte';

// Allowlist: category.icon is free text from the API (kebab-case Lucide name), so only these are rendered.
export const CATEGORY_ICONS: Record<string, Component> = {
	utensils: Utensils, 'shopping-cart': ShoppingCart, car: Car, bus: Bus, house: House, 'heart-pulse': HeartPulse, pill: Pill, clapperboard: Clapperboard,
	tv: Tv, 'graduation-cap': GraduationCap, coffee: Coffee, 'credit-card': CreditCard, landmark: Landmark, banknote: Banknote, wallet: Wallet, tag: Tag,
	sparkles: Sparkles, 'arrow-left-right': ArrowLeftRight, users: Users, plane: Plane, gift: Gift, shirt: Shirt, fuel: Fuel, wifi: Wifi, phone: Phone,
	dumbbell: Dumbbell, 'paw-print': PawPrint, baby: Baby, wrench: Wrench, zap: Zap, briefcase: Briefcase
};

export const iconFor = (name: string | null | undefined): Component => (name && CATEGORY_ICONS[name]) || Tag;
