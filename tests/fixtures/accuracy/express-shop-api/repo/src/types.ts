// Shared wire types for the shop API.

export interface Product {
  id: string;
  name: string;
  price: number;
  discount: number | null;
  inStock: boolean;
  tags: string[];
}

export interface CreateProduct {
  name: string;
  price: number;
}

export interface Order {
  id: string;
  productId: string;
  quantity: number;
  status: "pending" | "shipped";
}

export interface CreateOrder {
  productId: string;
  quantity: number;
}

export interface Health {
  status: string;
}
